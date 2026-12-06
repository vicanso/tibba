#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request};
use axum::response::Response;
use axum_extra::extract::cookie::Key;
use http_body_util::BodyExt;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tibba::app_ctx::AppCtx;
use tibba::router::{RouterParams, new_router_with_params};
use tibba_auth::SessionParams;
use tibba_cache::{RedisCache, RedisClient, new_redis_client};
use tibba_config::Config;
use tibba_middleware::{MiddlewareOptions, MiddlewareStackParams, apply_middleware_stack};
use tibba_runtime::AppState;
use tibba_util::uuid;
use tower::ServiceExt;

pub const TEST_SECRET: &str = "tibba-test-secret-0123456789abcdef0123456789";

pub fn redis_uri() -> String {
    std::env::var("TIBBA_TEST_REDIS_URI")
        .or_else(|_| std::env::var("TIBBA_WEB__REDIS__URI"))
        .unwrap_or_else(|_| "redis://127.0.0.1:6379".to_string())
}

/// 为当前测试的 Tokio runtime 创建独立的 RedisClient（避免跨 runtime 共享连接导致 broken pipe）。
pub fn new_test_redis_client() -> &'static RedisClient {
    let uri = redis_uri();
    let cfg = Config::builder()
        .add_toml(format!("uri = \"{uri}\""))
        .build()
        .expect("build test redis config");
    let client = new_redis_client(&cfg).expect("create test redis client");
    Box::leak(Box::new(client))
}

/// 确认测试所依赖的 PostgreSQL 与 Redis 已启动，未启动时给出明确提示。
pub async fn ensure_test_deps() {
    let db_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://tibba:tibba@127.0.0.1:5432/tibba".to_string());
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(2))
        .connect(&db_url)
        .await
        .unwrap_or_else(|err| {
            panic!("PostgreSQL 连接失败 ({err})；请先运行 `make deps-up` 启动依赖服务")
        });
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .unwrap_or_else(|err| {
            panic!("PostgreSQL 探活失败 ({err})；请先运行 `make deps-up` 启动依赖服务")
        });
    pool.close().await;

    let uri = redis_uri();
    let cfg = Config::builder()
        .add_toml(format!("uri = \"{uri}\""))
        .build()
        .expect("build test redis config");
    let client = new_redis_client(&cfg).unwrap_or_else(|err| {
        panic!("Redis 初始化失败 ({err})；请先运行 `make deps-up` 启动依赖服务")
    });
    let client: &'static RedisClient = Box::leak(Box::new(client));
    let cache = RedisCache::new(client);
    cache.ping().await.unwrap_or_else(|err| {
        panic!("Redis 连接失败 ({err})；请先运行 `make deps-up` 启动依赖服务")
    });
    client.close();
}

pub struct TestApp {
    pub router: Router,
    pub pool: &'static PgPool,
    pub cache: &'static RedisCache,
    pub state: &'static AppState,
    pub session_params: Arc<SessionParams>,
}

impl TestApp {
    pub async fn new(pool: PgPool) -> Self {
        let prefix = format!("test:{}:", uuid());
        let cache = RedisCache::new(new_test_redis_client()).with_prefix(prefix);
        cache.ping().await.unwrap_or_else(|err| {
            panic!("Redis 连接失败 ({err})；请先运行 `make deps-up` 启动依赖服务")
        });

        let pool: &'static PgPool = Box::leak(Box::new(pool));
        let cache: &'static RedisCache = Box::leak(Box::new(cache));
        let state_val = AppState::new("test-commit")
            .with_name("tibba")
            .with_version(env!("CARGO_PKG_VERSION"));
        state_val.run();
        let state: &'static AppState = Box::leak(Box::new(state_val));

        let ctx = AppCtx { state, pool, cache };
        let router = new_router_with_params(
            &ctx,
            RouterParams {
                secret: TEST_SECRET,
                prefix: Some("/api"),
            },
        )
        .expect("build test router");

        let key = Key::from(&[0x42u8; 64]);
        let session_params = Arc::new(
            SessionParams::new(key)
                .with_cookie("tibba_web")
                .with_ttl(3600)
                .with_max_renewal(5),
        );
        let stack_params = MiddlewareStackParams::new(state, cache, session_params.clone())
            .with_options(MiddlewareOptions::default().with_otel(false));
        let router = apply_middleware_stack(router, stack_params);

        Self {
            router,
            pool,
            cache,
            state,
            session_params,
        }
    }

    pub async fn send(&self, mut req: Request<Body>) -> Response {
        if req.extensions().get::<ConnectInfo<SocketAddr>>().is_none() {
            req.extensions_mut()
                .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))));
        }
        self.router
            .clone()
            .oneshot(req)
            .await
            .expect("oneshot request")
    }

    pub async fn get(&self, uri: &str) -> Response {
        let req = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Body::empty())
            .expect("build get request");
        self.send(req).await
    }

    pub async fn text_body(resp: Response) -> String {
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("read body")
            .to_bytes();
        String::from_utf8(bytes.to_vec()).expect("utf8 body")
    }

    pub async fn json_body(resp: Response) -> serde_json::Value {
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("read body")
            .to_bytes();
        serde_json::from_slice(&bytes).expect("json body")
    }
}
