// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! 日志初始化与格式控制（生产默认 JSON，开发/测试默认可读格式，支持 `LOG_FORMAT` 覆盖）。

#[cfg(feature = "otel")]
use opentelemetry_otlp::WithExportConfig;
use tibba_util::{is_development, is_production};
#[cfg(feature = "otel")]
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::time::OffsetTime;
use tracing_subscriber::layer::{Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

#[cfg(feature = "otel")]
const LOG_TARGET: &str = "tibba:app";

/// 日志输出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Pretty,
}

/// 解析日志格式：显式 `LOG_FORMAT`（`json` / `pretty`）优先，否则按环境默认
/// （`production` 为 JSON，其余为可读格式）。
#[must_use]
pub fn resolve_log_format(override_val: Option<&str>, production: bool) -> LogFormat {
    match override_val.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) if v.eq_ignore_ascii_case("json") => LogFormat::Json,
        Some(v) if v.eq_ignore_ascii_case("pretty") => LogFormat::Pretty,
        _ if production => LogFormat::Json,
        _ => LogFormat::Pretty,
    }
}

fn build_timer() -> OffsetTime<time::format_description::well_known::Rfc3339> {
    OffsetTime::local_rfc_3339().unwrap_or_else(|_| {
        OffsetTime::new(
            time::UtcOffset::UTC,
            time::format_description::well_known::Rfc3339,
        )
    })
}

/// 根据日志格式和输出目标构造 tracing fmt layer（封装以便单测注入内存 writer）。
pub fn build_fmt_layer<S, W>(
    format: LogFormat,
    writer: W,
) -> Box<dyn Layer<S> + Send + Sync + 'static>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let timer = build_timer();
    match format {
        LogFormat::Json => tracing_subscriber::fmt::layer()
            .json()
            .with_writer(writer)
            .with_timer(timer)
            .with_ansi(false)
            .with_target(true)
            .with_current_span(true)
            .with_span_list(true)
            .flatten_event(true)
            .boxed(),
        LogFormat::Pretty => tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_timer(timer)
            .with_ansi(is_development())
            .boxed(),
    }
}

/// 初始化日志 + 可选 OTLP 分布式追踪。
///
/// 环境变量：
/// - `LOG_FORMAT` —— `json` 或 `pretty`（未设置时生产环境默认 `json`，dev/test 默认 `pretty`）
/// - `OTEL_EXPORTER_OTLP_ENDPOINT` —— OTLP collector 地址，如 `http://otel-collector:4318`。
///   缺省 / 空时 telemetry 完全关闭，仅打 fmt 日志，0 网络开销
/// - `OTEL_SERVICE_NAME` —— 资源 `service.name` 标签；缺省 `tibba`
pub fn init_logger() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log_format =
        resolve_log_format(std::env::var("LOG_FORMAT").ok().as_deref(), is_production());
    let fmt_layer = build_fmt_layer(log_format, std::io::stdout);

    #[cfg(feature = "otel")]
    let registry = tracing_subscriber::registry()
        .with(filter)
        .with(fmt_layer)
        .with(build_otel_layer());

    #[cfg(not(feature = "otel"))]
    let registry = tracing_subscriber::registry().with(filter).with(fmt_layer);

    registry.init();
}

/// 进程级 OTLP provider 句柄：优雅退出时 `shutdown` 刷出残余 span。
#[cfg(feature = "otel")]
static OTEL_PROVIDER: std::sync::OnceLock<opentelemetry_sdk::trace::SdkTracerProvider> =
    std::sync::OnceLock::new();

/// 构造 OTLP tracing layer。配置缺失 / 构造失败时返回 None，
/// 让上游的 `.with(None)` 静默忽略——与"未启用"语义等价。
#[cfg(feature = "otel")]
fn build_otel_layer<S>()
-> Option<tracing_opentelemetry::OpenTelemetryLayer<S, opentelemetry_sdk::trace::Tracer>>
where
    S: tracing::Subscriber + for<'span> tracing_subscriber::registry::LookupSpan<'span>,
{
    let endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
        .ok()
        .filter(|s| !s.is_empty())?;
    let service_name = std::env::var("OTEL_SERVICE_NAME").unwrap_or_else(|_| "tibba".to_string());

    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(&endpoint)
        .build()
        .map_err(|e| eprintln!("otlp exporter init failed (telemetry disabled): {e}"))
        .ok()?;

    let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(
            opentelemetry_sdk::Resource::builder()
                .with_service_name(service_name)
                .build(),
        )
        .build();
    let tracer = opentelemetry::trace::TracerProvider::tracer(&provider, "tibba");

    // 克隆一份挂全局，原件存 OnceLock 供进程退出时 shutdown
    opentelemetry::global::set_tracer_provider(provider.clone());
    let _ = OTEL_PROVIDER.set(provider);
    // 注册 W3C Trace Context 全局 propagator：入站 otel_trace 与出站 tibba-request 共用
    opentelemetry::global::set_text_map_propagator(
        opentelemetry_sdk::propagation::TraceContextPropagator::new(),
    );

    Some(tracing_opentelemetry::layer().with_tracer(tracer))
}

/// 优雅关闭 OTLP：刷出 batch 中未导出的 span。未启用 telemetry 时为 no-op。
#[cfg(feature = "otel")]
pub fn shutdown_otel() {
    if let Some(provider) = OTEL_PROVIDER.get() {
        if let Err(e) = provider.shutdown() {
            warn!(target: LOG_TARGET, error = %e, "otel provider shutdown failed");
        } else {
            info!(target: LOG_TARGET, "otel provider shut down");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};
    use tracing::Level;
    use tracing_subscriber::filter::LevelFilter;

    #[derive(Clone, Default)]
    struct BufWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for BufWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for BufWriter {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn resolve_log_format_respects_override_and_env() {
        assert_eq!(resolve_log_format(None, true), LogFormat::Json);
        assert_eq!(resolve_log_format(None, false), LogFormat::Pretty);
        assert_eq!(resolve_log_format(Some("json"), false), LogFormat::Json);
        assert_eq!(resolve_log_format(Some("PRETTY"), true), LogFormat::Pretty);
        assert_eq!(resolve_log_format(Some("  "), true), LogFormat::Json);
        assert_eq!(
            resolve_log_format(Some("unknown"), false),
            LogFormat::Pretty
        );
    }

    #[test]
    fn json_format_emits_structured_fields_and_span_without_ansi() {
        let buf = BufWriter::default();
        let subscriber = tracing_subscriber::registry()
            .with(EnvFilter::new("info"))
            .with(build_fmt_layer(LogFormat::Json, buf.clone()));

        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!(
                target: "tibba:middleware",
                "request",
                request_id = "req-abc-123",
            );
            let _enter = span.enter();
            tracing::info!(
                target: "tibba:app",
                status = 200,
                "handled request"
            );
        });

        let raw = String::from_utf8(buf.0.lock().expect("lock").clone()).expect("utf8");
        assert!(!raw.contains('\x1b'), "JSON 日志不得含 ANSI 转义符: {raw}");
        let line = raw.lines().next().expect("at least one log line");
        let json: serde_json::Value = serde_json::from_str(line).expect("valid json line");
        assert!(json.get("timestamp").is_some(), "{json}");
        assert_eq!(json["target"], "tibba:app");
        assert_eq!(json["status"], 200);
        assert_eq!(json["message"], "handled request");
        assert_eq!(json["span"]["name"], "request");
        assert_eq!(json["span"]["request_id"], "req-abc-123");
        assert!(json.get("spans").is_some(), "{json}");
    }

    #[test]
    fn rust_log_supports_per_target_directives() {
        for spec in [
            "info",
            "INFO",
            "Debug",
            "warn",
            "tibba:cache=debug",
            "info,tibba:cache=debug",
            "warn,tibba:request=info,tibba:hook=trace",
        ] {
            assert!(
                EnvFilter::try_new(spec).is_ok(),
                "RUST_LOG={spec:?} 应当可被解析"
            );
        }
    }

    #[test]
    fn per_target_directive_raises_max_level() {
        let filter = EnvFilter::try_new("warn,tibba:cache=debug").expect("指令应可解析");
        assert_eq!(filter.max_level_hint(), Some(LevelFilter::DEBUG));

        let filter = EnvFilter::try_new("warn").expect("指令应可解析");
        assert_eq!(filter.max_level_hint(), Some(LevelFilter::WARN));
    }

    #[test]
    fn malformed_directive_falls_back_to_info() {
        assert!(EnvFilter::try_new("=not a level=").is_err());
        let filter = EnvFilter::try_new("=not a level=")
            .unwrap_or_else(|_| EnvFilter::new(Level::INFO.as_str()));
        assert_eq!(filter.max_level_hint(), Some(LevelFilter::INFO));
    }
}
