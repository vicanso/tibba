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

use arc_swap::ArcSwap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 当前请求的追踪上下文，记录设备 ID、Trace ID、起始时间和登录账号。
#[derive(Debug)]
pub struct Context {
    /// 设备 ID
    pub device_id: String,
    /// 链路追踪 ID
    pub trace_id: String,
    /// 请求开始时间（用于计算耗时）
    start_time: Instant,
    /// 当前登录账号，无锁原子更新
    account: ArcSwap<String>,
    /// 当前调用应用 ID（应用签名认证时填充），无锁原子更新
    app_id: ArcSwap<String>,
}

impl Context {
    /// 创建新的请求上下文，记录设备 ID 和 Trace ID，并以当前时刻为起始时间。
    #[must_use]
    pub fn new(device_id: impl Into<String>, trace_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            trace_id: trace_id.into(),
            start_time: Instant::now(),
            account: ArcSwap::new(Arc::new(String::new())),
            app_id: ArcSwap::new(Arc::new(String::new())),
        }
    }

    /// 返回自请求开始以来经过的时间。
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.start_time.elapsed()
    }

    /// 返回自请求开始以来经过的毫秒数。
    ///
    /// 超过 `u64::MAX` 毫秒时饱和，不回绕——与 `tibba_util::Stopwatch::elapsed_ms`
    /// 的溢出行为保持一致（此前这里是裸 `as u64` 截断，同一个「经过毫秒数」的
    /// 概念在两处有两种溢出语义）。
    #[must_use]
    pub fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.start_time.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// 返回当前上下文关联的登录账号。
    #[must_use]
    pub fn get_account(&self) -> Arc<String> {
        self.account.load_full()
    }

    /// 设置当前上下文的登录账号，无锁原子写入。
    pub fn set_account(&self, account: impl Into<String>) {
        self.account.store(Arc::new(account.into()));
    }

    /// 返回当前上下文关联的应用 ID。
    #[must_use]
    pub fn get_app_id(&self) -> Arc<String> {
        self.app_id.load_full()
    }

    /// 设置当前上下文的应用 ID，无锁原子写入。
    pub fn set_app_id(&self, app_id: impl Into<String>) {
        self.app_id.store(Arc::new(app_id.into()));
    }
}

tokio::task_local! {
    /// Tokio task-local 变量，存储当前请求的追踪上下文，生命周期与请求任务绑定。
    pub static CTX: Arc<Context>;
}
