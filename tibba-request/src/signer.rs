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

//! 出站应用签名拦截器（ADR-0003）：为请求 query 追加 `app_id`、`app_ts`、`app_sign`。

use crate::{BoxFuture, Error, HttpInterceptor};
use reqwest::RequestBuilder;
use std::fmt;
use tibba_util::{APP_ID_PARAM, APP_SIGN_PARAM, APP_TS_PARAM, sign_app_request, timestamp};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Error>;

/// 为内部服务间调用自动附加 query HMAC 签名的客户端拦截器。
#[derive(Clone)]
pub struct AppSigner {
    app_id: String,
    app_secret: Zeroizing<String>,
    service: String,
}

impl fmt::Debug for AppSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppSigner")
            .field("app_id", &self.app_id)
            .field("app_secret", &"[REDACTED]")
            .field("service", &self.service)
            .finish()
    }
}

impl AppSigner {
    /// 以 `app_id` 与明文 `app_secret` 构造签名拦截器。
    #[must_use]
    pub fn new(app_id: impl Into<String>, app_secret: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            app_secret: Zeroizing::new(app_secret.into()),
            service: "app_signer".to_string(),
        }
    }

    /// 设置关联的服务名称，用于构造错误上下文。
    #[must_use]
    pub fn with_service(mut self, service: impl Into<String>) -> Self {
        self.service = service.into();
        self
    }
}

impl HttpInterceptor for AppSigner {
    fn request(&self, req: RequestBuilder) -> BoxFuture<'_, Result<RequestBuilder>> {
        let app_id = self.app_id.clone();
        let app_secret = self.app_secret.clone();
        let service = self.service.clone();
        Box::pin(async move {
            let (client, built) = req.build_split();
            let mut request = built.map_err(|source| Error::Build {
                service: service.clone(),
                source,
            })?;
            let ts = timestamp();
            let method = request.method().as_str().to_string();
            let path = request.url().path().to_string();
            let sign = sign_app_request(app_secret.as_str(), &app_id, ts, &method, &path).map_err(
                |e| Error::Common {
                    service,
                    message: e.message().to_string(),
                },
            )?;
            {
                let mut pairs = request.url_mut().query_pairs_mut();
                pairs.append_pair(APP_ID_PARAM, &app_id);
                pairs.append_pair(APP_TS_PARAM, &ts.to_string());
                pairs.append_pair(APP_SIGN_PARAM, &sign);
            }
            Ok(RequestBuilder::from_parts(client, request))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use reqwest::{Client as ReqwestClient, Method};
    use std::collections::HashMap;
    use tibba_util::verify_app_request;

    async fn sign_and_verify(method: Method, url: &str) {
        let app_id = "app_test0123456789abcdef01";
        let secret = "super-secret-for-signer-test";
        let signer = AppSigner::new(app_id, secret).with_service("test-svc");

        let client = ReqwestClient::new();
        let builder = client.request(method.clone(), url);
        let signed = signer.request(builder).await.expect("sign request");
        let built = signed.build().expect("build signed request");

        let pairs: HashMap<String, String> = built
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

        assert_eq!(pairs.get(APP_ID_PARAM).map(String::as_str), Some(app_id));
        let ts: i64 = pairs
            .get(APP_TS_PARAM)
            .expect("app_ts")
            .parse()
            .expect("i64");
        let sign = pairs.get(APP_SIGN_PARAM).expect("app_sign");

        assert!(
            verify_app_request(
                secret,
                app_id,
                ts,
                method.as_str(),
                built.url().path(),
                sign
            )
            .expect("verify")
        );
    }

    #[tokio::test]
    async fn app_signer_matches_server_verify_across_paths_and_queries() {
        sign_and_verify(Method::GET, "http://127.0.0.1:8080/api/notes").await;
        sign_and_verify(
            Method::POST,
            "http://127.0.0.1:8080/api/files/hello%20world?page=2&keyword=rust%20lang",
        )
        .await;
    }

    #[test]
    fn app_signer_debug_redacts_secret() {
        let signer = AppSigner::new("app_demo", "top-secret-value");
        let dbg = format!("{signer:?}");
        assert!(dbg.contains("app_demo"));
        assert!(!dbg.contains("top-secret-value"));
    }
}
