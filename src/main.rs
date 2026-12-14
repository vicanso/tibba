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

use std::net::SocketAddr;
use std::sync::Arc;
use tibba::{app_ctx, config, jobs, logger, metrics, router};
use tibba_middleware::{Cors, MiddlewareOptions, MiddlewareStackParams, apply_middleware_stack};
use tibba_runtime::{install_shutdown_signal, shutdown_token};
use tibba_util::is_production;
use tracing::{error, info, warn};

/// 应用入口模块的 tracing target。
/// 可通过 `RUST_LOG=tibba:app=info`（或 `debug`）进行过滤。
const LOG_TARGET: &str = "tibba:app";

/// 按 `basic.super_admins` 为已存在的账号授予超级管理员角色（幂等）。
///
/// 超管的来源必须是运维显式声明的配置，而不是「谁先注册谁就是」。
/// 启动前已配置的账号在注册当下也会自动授予 `su`；若是先注册后补充配置，则启动时告警并在重启后补授。
async fn bootstrap_super_admins(
    pool: &'static sqlx::PgPool,
) -> Result<(), Box<dyn std::error::Error>> {
    use tibba::models::user::{ROLE_SUPER_ADMIN, UserModel};
    let model = UserModel::new();
    for account in &config::must_get_basic_config().super_admins {
        let granted = model
            .grant_role_by_account(pool, account, ROLE_SUPER_ADMIN)
            .await?;
        if granted {
            warn!(target: LOG_TARGET, account, "granted super admin role");
        } else if model.get_by_account(pool, account).await?.is_none() {
            warn!(
                target: LOG_TARGET,
                account,
                "super admin account not found, register it then restart"
            );
        }
    }
    Ok(())
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // 尽早安装：SIGINT / SIGTERM 都触发同一个进程级信号，HTTP 服务、cron 调度器
    // 与各后台循环共享它。
    install_shutdown_signal();
    info!(
        target: LOG_TARGET,
        rust_env = tibba_util::get_env(),
        production = tibba_util::is_production(),
        "starting"
    );
    if !tibba_util::is_production() {
        warn!(
            target: LOG_TARGET,
            rust_env = tibba_util::get_env(),
            "running with development relaxations (demo secret, insecure cookies); never use in production"
        );
    }

    config::init_config()?;
    tibba_middleware::set_trusted_proxies(config::must_get_basic_config().trusted_proxy_nets()?);
    metrics::install_recorder()?;

    let ctx = app_ctx::init().await?;
    bootstrap_super_admins(ctx.pool).await?;
    // 启动前业务钩子：在连接池就绪后、对外提供服务前按优先级顺序执行（fail-fast）
    tibba_runtime::run_before_tasks().await?;
    jobs::register_jobs_and_schedules(ctx.pool, ctx.cache)?;
    let job_workers = tibba_model::job::start(ctx.pool, config::must_get_job_config().concurrency);
    let mut scheduler = tibba_runtime::run_scheduler_jobs().await?;

    let basic_config = config::must_get_basic_config();
    let app = router::new_router(ctx)?;

    // CORS：配置白名单 + 生产 fail-fast（禁止任意来源）
    let mut cors_cfg = Cors::default().with_allow_credentials(basic_config.cors_allow_credentials);
    for origin in &basic_config.cors_allow_origins {
        cors_cfg = cors_cfg.add_allow_origin(origin);
    }
    if is_production() {
        cors_cfg
            .assert_production_safe()
            .map_err(|msg| -> Box<dyn std::error::Error> { msg.into() })?;
    }

    let mw = MiddlewareOptions::default().with_otel(cfg!(feature = "otel"));
    info!(
        target: LOG_TARGET,
        otel = mw.otel,
        http_cache = mw.http_cache,
        csrf = mw.csrf,
        "middleware options"
    );

    let session_params = Arc::new(config::get_session_params()?);
    let app_auth =
        tibba::models::app::build_app_auth_state(ctx.pool, ctx.cache, &basic_config.secret);
    let stack_params = MiddlewareStackParams::new(ctx.state, ctx.cache, session_params)
        .with_cors(cors_cfg)
        .with_timeout(basic_config.timeout)
        .with_options(mw)
        .with_app_auth(app_auth);
    let app = apply_middleware_stack(app, stack_params);

    let state = ctx.state;
    state.run();

    let bind_addr = basic_config.bind_addr();
    info!("listening on http://{bind_addr}/");
    let listener = tokio::net::TcpListener::bind(&*bind_addr).await?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_token().cancelled().await;
        // 收到退出信号第一时间切换为停止态，让 /healthz / /readyz 尽快摘除实例
        state.stop();
        if is_production() {
            // 给负载均衡预留摘流窗口，再停止接新连接并排空在途 HTTP 请求
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    })
    .await?;

    // 严格停机顺序：
    // 1. 停止接收 HTTP 并排空在途请求（上面 axum::serve 已返回）
    // 2. 停止定时调度器
    // 3. 停止异步任务 worker 并等待在途任务（上限 15s）
    // 4. 运行业务关闭钩子（连接池仍存活）
    // 5. 关闭连接池
    if let Err(e) = scheduler.shutdown().await {
        warn!(target: LOG_TARGET, error = %e, "scheduler shutdown failed");
    }
    job_workers
        .shutdown(std::time::Duration::from_secs(15))
        .await;
    if let Err(e) = tibba_runtime::run_after_tasks().await {
        warn!(target: LOG_TARGET, error = %e, "run after tasks failed");
    }

    app_ctx::shutdown(ctx).await;

    #[cfg(feature = "otel")]
    logger::shutdown_otel();

    Ok(())
}

async fn start() {
    if let Err(e) = run().await {
        error!(target: LOG_TARGET, event = "launch_app", message = ?e);
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let message = info.to_string();
        error!(target: LOG_TARGET, event = "panic", message = %message);
        std::process::exit(1);
    }));
    logger::init_logger();
    let cpus = std::env::var("TIBBA_THREADS")
        .map(|v| v.parse::<usize>().unwrap_or(num_cpus::get()))
        .unwrap_or(num_cpus::get())
        .max(1);
    info!(threads = cpus, "start static server");
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(cpus)
        .build()
        .unwrap_or_else(|e| panic!("failed to build tokio runtime: {}", e))
        .block_on(start());
}
