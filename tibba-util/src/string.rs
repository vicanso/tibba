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

use super::{HmacInitSnafu, timestamp};
use hex::encode;
use hmac::{Hmac, KeyInit, Mac};
use nanoid::nanoid;
use sha2::{Digest, Sha256};
use snafu::ResultExt;
use std::io::{Cursor, Write};
use subtle::ConstantTimeEq;
use tibba_error::Error;
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;

/// HMAC-SHA256 类型别名，与 `tibba-crypto::KeyGrip` 保持一致。
type HmacSha256 = Hmac<Sha256>;

/// HMAC-SHA256 摘要字节长度。
const HMAC_SHA256_LEN: usize = 32;

const SIGNATURE_TTL_SECS: i64 = 5 * 60; // 5 minutes

/// 常数时间字节切片比较，避免签名校验时按字节短路泄露时序侧信道。
///
/// 走 `subtle`（workspace 内 `tibba-totp` 已在用）而不是手写 XOR 折叠：手写版本
/// 依赖「编译器不会把这个循环优化成短路比较」这一无法在源码层保证的假设，
/// `subtle` 用优化屏障把它落实下来。长度不一致直接 false——签名长度固定
/// （固定 32 字节摘要），长度本身是公开信息，不构成额外侧信道。
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// 以 `secret` 为密钥对各段做 HMAC-SHA256，返回 32 字节原始摘要。
fn hmac_sha256_bytes(
    secret: &[u8],
    parts: &[&[u8]],
) -> std::result::Result<[u8; HMAC_SHA256_LEN], crate::Error> {
    let mut mac = HmacSha256::new_from_slice(secret).context(HmacInitSnafu)?;
    for part in parts {
        mac.update(part);
    }
    Ok(mac.finalize().into_bytes().into())
}

/// 以 `secret` 为密钥对各段做 HMAC-SHA256，返回小写十六进制摘要。
///
/// # 为什么是 HMAC 而不是 `sha256(value ":" secret)`
/// 此前用的是 secret-suffix 构造（把密钥拼在消息后面再整体哈希）。它虽然躲开了
/// secret-prefix 的长度扩展攻击，却是一个**未经标准化审视**的自制 MAC：其安全性
/// 直接押在底层哈希的抗碰撞性上，而 HMAC 的安全性只需要压缩函数是伪随机的，
/// 论证强度完全不同。既然 `hmac` 已经是 workspace 依赖（`tibba-crypto::KeyGrip`
/// 在用），没有理由在另一处自造一个。
///
/// 输出仍是 64 字符十六进制，与旧实现同形，`x_sha256` 这类格式校验无需改动。
fn hmac_sha256(secret: &[u8], parts: &[&[u8]]) -> Result<String> {
    Ok(encode(hmac_sha256_bytes(secret, parts)?))
}

/// 零堆分配签名校验：直接将待校验 hex 摘要解码到 32 字节栈缓冲区后再常数时间比对，
/// 同时兼容大小写十六进制输入。
fn verify_hmac_sha256(secret: &[u8], parts: &[&[u8]], hash: &str) -> Result<bool> {
    let mut provided = [0u8; HMAC_SHA256_LEN];
    if hex::decode_to_slice(hash, &mut provided).is_err() {
        return Ok(false);
    }
    let expected = hmac_sha256_bytes(secret, parts)?;
    Ok(constant_time_eq(&expected, &provided))
}

/// 生成 UUIDv7 字符串（`xxxxxxxx-xxxx-7xxx-xxxx-xxxxxxxxxxxx`）。
///
/// 同一进程内生成的 ID **严格按生成顺序递增**，适合作数据库主键 / 游标分页键。
///
/// # 此前的实现与文档不符
/// 旧版手工取 `SystemTime` 再 `Timestamp::from_unix(NoContext, ..)`：`NoContext`
/// 意味着同一毫秒内的计数位全是随机数，于是同一毫秒生成的两个 ID **先后顺序是随机的**
/// ——而文档写的恰恰是「Monotonic ordering within the same timestamp」。
/// 拿它做游标分页时，同毫秒插入的行会被跳过或重复返回。
///
/// 改用 `Uuid::now_v7()`：它使用进程内共享的计数器上下文，uuid crate 保证
/// 「All UUIDs generated through this method by the same process are guaranteed
/// to be ordered by their creation」。
pub fn uuid() -> String {
    Uuid::now_v7().to_string()
}

/// 生成指定长度的 URL 安全 NanoID 字符串。
///
/// # 参数
/// * `size` - 生成 ID 的长度
///
/// # 返回值
/// * 指定长度的随机 NanoID 字符串
pub fn nanoid(size: usize) -> String {
    nanoid!(size)
}

/// 按指定小数位数格式化浮点数（最多保留 4 位小数）。
///
/// # 参数
/// * `value` - 待格式化的浮点数
/// * `precision` - 小数位数（上限截断为 4）
///
/// # 返回值
/// * 格式化后的定点数字符串
///
/// # 示例
/// ```ignore
/// assert_eq!("1.12", float_to_fixed(1.123412, 2));
/// assert_eq!("1", float_to_fixed(1.123412, 0));
/// ```
pub fn float_to_fixed(value: f64, precision: usize) -> String {
    let p = precision.min(4);
    format!("{value:.p$}")
}

fn sha256_multi(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    encode(hasher.finalize())
}

/// 计算输入字节切片的 SHA-256 小写十六进制摘要。
///
/// # 参数
/// * `data` - 待哈希的原始字节切片
///
/// # 返回值
/// * 64 字符小写十六进制 SHA-256 摘要
pub fn sha256(data: &[u8]) -> String {
    sha256_multi(&[data])
}

/// 用 `secret` 对 `value` 做 HMAC-SHA256 签名，返回 64 字符十六进制摘要。
///
/// 校验用 [`validate_sign_hash`]。需要带时效的签名用 [`timestamp_hash`]。
///
/// # 兼容性
/// 返回值由 secret-suffix SHA-256 改为 HMAC-SHA256，**同一输入的签名与旧版本不同**。
/// 格式（64 位小写十六进制）未变。
pub fn sign_hash(value: &str, secret: &str) -> Result<String> {
    hmac_sha256(secret.as_bytes(), &[value.as_bytes()])
}

/// 用 `secret` 对「当前时间戳 + `value`」做 HMAC-SHA256 签名。
///
/// 返回 `(ts, hash)`，两者都要回给客户端并在后续请求中原样带回，由
/// [`validate_timestamp_hash`] 校验时效与签名。
///
/// 时间戳**参与签名**，因此客户端无法在不失效的前提下篡改它来延长有效期。
///
/// # 兼容性
/// 同 [`sign_hash`]：算法已换成 HMAC-SHA256，旧签名不再通过校验。签名有效期只有
/// [`SIGNATURE_TTL_SECS`]（5 分钟），滚动发布期间最多出现这一窗口的校验失败，
/// 客户端重新取一次令牌即可。
pub fn timestamp_hash(value: &str, secret: &str) -> Result<(i64, String)> {
    let ts = timestamp();
    let ts_str = ts.to_string();
    let hash = hmac_sha256(
        secret.as_bytes(),
        &[ts_str.as_bytes(), b":", value.as_bytes()],
    )?;
    Ok((ts, hash))
}

/// 校验 [`sign_hash`] 产生的签名，不匹配时返回错误。
///
/// 比较走常数时间：直接 `!=` 比 hex 字符串会泄露逐字节比较的时序，
/// 攻击者可借此逐字节推断出合法签名。
pub fn validate_sign_hash(value: &str, hash: &str, secret: &str) -> Result<()> {
    if !verify_hmac_sha256(secret.as_bytes(), &[value.as_bytes()], hash)? {
        return Err(Error::new("signature is invalid")
            .with_category("sign_hash")
            .with_status(401));
    }
    Ok(())
}

/// 校验 [`timestamp_hash`] 产生的签名：先查时效，再常数时间比对摘要。
///
/// `ts` 与当前时间相差超过 [`SIGNATURE_TTL_SECS`] 即判为过期。用绝对值比较，
/// 未来时间戳同样受限，避免客户端把 `ts` 调到远期换取一个长期有效的签名。
pub fn validate_timestamp_hash(ts: i64, value: &str, hash: &str, secret: &str) -> Result<()> {
    let category = "timestamp_hash";
    if timestamp().saturating_sub(ts).saturating_abs() > SIGNATURE_TTL_SECS {
        return Err(Error::new("signature is expired")
            .with_category(category)
            .with_status(401));
    }
    let mut ts_buf = [0u8; 24];
    let mut cursor = Cursor::new(&mut ts_buf[..]);
    let _ = write!(&mut cursor, "{ts}");
    let ts_len = cursor.position() as usize;

    if !verify_hmac_sha256(
        secret.as_bytes(),
        &[&ts_buf[..ts_len], b":", value.as_bytes()],
        hash,
    )? {
        return Err(Error::new("signature is invalid")
            .with_category(category)
            .with_status(401));
    }
    Ok(())
}

/// 应用签名认证在 query 中携带的参数名。
pub const APP_ID_PARAM: &str = "app_id";
/// 应用签名认证在 query 中携带的时间戳参数名（Unix 秒）。
pub const APP_TS_PARAM: &str = "app_ts";
/// 应用签名认证在 query 中携带的 HMAC-SHA256 十六进制签名参数名。
pub const APP_SIGN_PARAM: &str = "app_sign";

/// 构造应用请求待签名字符串：`"{app_id}\n{app_ts}\n{METHOD}\n{PATH}"`。
fn build_app_sign_payload(app_id: &str, app_ts: i64, method: &str, path: &str) -> String {
    format!(
        "{app_id}\n{app_ts}\n{}\n{path}",
        method.to_ascii_uppercase()
    )
}

/// 计算应用请求的 HMAC-SHA256 小写十六进制签名。
pub fn sign_app_request(
    app_secret: &str,
    app_id: &str,
    app_ts: i64,
    method: &str,
    path: &str,
) -> Result<String> {
    let payload = build_app_sign_payload(app_id, app_ts, method, path);
    hmac_sha256(app_secret.as_bytes(), &[payload.as_bytes()])
}

/// 常数时间校验应用请求签名（兼容大小写十六进制）。
pub fn verify_app_request(
    app_secret: &str,
    app_id: &str,
    app_ts: i64,
    method: &str,
    path: &str,
    sign: &str,
) -> Result<bool> {
    let payload = build_app_sign_payload(app_id, app_ts, method, path);
    verify_hmac_sha256(app_secret.as_bytes(), &[payload.as_bytes()], sign)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Tests float_to_fixed function with various precisions
    #[test]
    fn to_fixed() {
        assert_eq!("1", float_to_fixed(1.123412, 0));
        assert_eq!("1.1", float_to_fixed(1.123412, 1));
        assert_eq!("1.12", float_to_fixed(1.123412, 2));
        assert_eq!("1.123", float_to_fixed(1.123412, 3));
        assert_eq!("1.1234", float_to_fixed(1.123412, 4));
        // precision >4 被截断为 4，避免过长格式串带来的开销
        assert_eq!("1.1234", float_to_fixed(1.123412, 10));
    }

    /// **回归守卫**：同一进程内生成的 UUIDv7 必须严格递增。
    ///
    /// 旧实现用 `NoContext`，同一毫秒内的 ID 顺序随机；紧密循环里生成大量 ID
    /// 必然有多个落在同一毫秒，此时旧实现几乎一定会出现逆序。
    #[test]
    fn uuid_v7_is_strictly_monotonic_within_process() {
        let ids: Vec<String> = (0..2000).map(|_| uuid()).collect();
        for pair in ids.windows(2) {
            assert!(
                pair[0] < pair[1],
                "UUIDv7 出现逆序: {} >= {}",
                pair[0],
                pair[1]
            );
        }
        // 版本号位必须是 7
        assert!(ids.iter().all(|id| id.as_bytes()[14] == b'7'));
    }

    #[test]
    fn sha256_is_stable_lowercase_hex() {
        // SHA-256("hello") 的标准向量；同时验证大小写与长度
        let h = sha256(b"hello");
        assert_eq!(
            h,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(h.len(), 64);
    }

    #[test]
    fn sign_hash_round_trip() {
        let sig = sign_hash("payload", "secret").unwrap();
        // 与旧实现同形：64 位小写十六进制，x_sha256 之类的格式校验无需改动
        assert_eq!(sig.len(), 64);
        assert!(sig.bytes().all(|b| b.is_ascii_hexdigit()));

        assert!(validate_sign_hash("payload", &sig, "secret").is_ok());
        assert!(validate_sign_hash("payload", &sig.to_ascii_uppercase(), "secret").is_ok());
        // 任一字段变化都应当让校验失败
        assert!(validate_sign_hash("payloadX", &sig, "secret").is_err());
        assert!(validate_sign_hash("payload", &sig, "secretX").is_err());
        assert!(validate_sign_hash("payload", "deadbeef", "secret").is_err());
        assert!(validate_sign_hash("payload", &"g".repeat(64), "secret").is_err());
    }

    /// 签名必须真的依赖密钥：换密钥要得到不同结果，且不能等于无密钥的裸哈希。
    #[test]
    fn sign_hash_is_keyed() {
        let a = sign_hash("payload", "secret-a").unwrap();
        let b = sign_hash("payload", "secret-b").unwrap();
        assert_ne!(a, b);
        assert_ne!(a, sha256(b"payload"), "签名不得退化成无密钥哈希");
    }

    /// **回归守卫**：HMAC 与旧的 secret-suffix 构造必须产出不同摘要。
    /// 若有人把实现改回 `sha256(value ":" secret)`，本例会失败。
    #[test]
    fn sign_hash_is_not_secret_suffix_sha256() {
        let legacy = sha256_multi(&[b"payload", b":", b"secret"]);
        assert_ne!(sign_hash("payload", "secret").unwrap(), legacy);
    }

    #[test]
    fn timestamp_hash_round_trip() {
        let (ts, sig) = timestamp_hash("payload", "secret").unwrap();
        assert!(validate_timestamp_hash(ts, "payload", &sig, "secret").is_ok());
        assert!(
            validate_timestamp_hash(ts, "payload", &sig.to_ascii_uppercase(), "secret").is_ok()
        );

        // 过期时间戳应当被拒绝（签名本身是对的，只是超出有效期）
        let expired_ts = ts - (SIGNATURE_TTL_SECS + 1);
        let expired_sig = hmac_sha256(
            b"secret",
            &[expired_ts.to_string().as_bytes(), b":", b"payload"],
        )
        .unwrap();
        let err =
            validate_timestamp_hash(expired_ts, "payload", &expired_sig, "secret").unwrap_err();
        assert!(err.to_string().contains("expired"));

        // 未来时间戳同样受限，避免用远期 ts 换一个长期有效的签名
        let future_ts = ts + (SIGNATURE_TTL_SECS + 1);
        let future_sig = hmac_sha256(
            b"secret",
            &[future_ts.to_string().as_bytes(), b":", b"payload"],
        )
        .unwrap();
        assert!(validate_timestamp_hash(future_ts, "payload", &future_sig, "secret").is_err());

        // 篡改 payload 或时间戳都应失败（ts 参与签名）
        assert!(validate_timestamp_hash(ts, "payloadX", &sig, "secret").is_err());
        assert!(validate_timestamp_hash(ts + 1, "payload", &sig, "secret").is_err());
    }

    /// 签名失败统一是 401，而非默认回退的 500。
    #[test]
    fn signature_failures_are_unauthorized() {
        let err = validate_sign_hash("payload", &"0".repeat(64), "secret").unwrap_err();
        assert_eq!(err.status(), 401);

        let err = validate_timestamp_hash(0, "payload", &"0".repeat(64), "secret").unwrap_err();
        assert_eq!(err.status(), 401);
    }

    #[test]
    fn constant_time_eq_basic() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        // 长度不同直接 false（长度本身公开，可早返回）
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"", b"x"));
        // 空切片相等
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn app_request_sign_and_verify_round_trip() {
        let secret = "test-app-secret";
        let sign =
            sign_app_request(secret, "app_123", 1_765_000_000, "post", "/api/notes").expect("sign");
        assert_eq!(sign.len(), 64);
        assert!(
            verify_app_request(
                secret,
                "app_123",
                1_765_000_000,
                "POST",
                "/api/notes",
                &sign
            )
            .expect("verify")
        );
        // 方法 / 路径 / 时间戳 / 密钥任一变动均不可通过
        assert!(
            !verify_app_request(secret, "app_123", 1_765_000_000, "GET", "/api/notes", &sign)
                .expect("verify")
        );
        assert!(
            !verify_app_request(secret, "app_123", 1_765_000_000, "POST", "/api/apps", &sign)
                .expect("verify")
        );
        assert!(
            !verify_app_request(
                secret,
                "app_123",
                1_765_000_001,
                "POST",
                "/api/notes",
                &sign
            )
            .expect("verify")
        );
        assert!(
            !verify_app_request(
                "wrong-secret",
                "app_123",
                1_765_000_000,
                "POST",
                "/api/notes",
                &sign
            )
            .expect("verify")
        );
    }
}
