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

use ipnet::{IpNet, Ipv4Net};
use std::net::IpAddr;

/// 将 `IpNet` 归一化：截断主机位，并将 `/96..=/128` 的 IPv4-mapped IPv6 网段映射为等价 IPv4 网段，
/// 以确保与 `IpAddr::to_canonical()` 一致。
#[must_use]
pub fn canonicalize_ip_net(net: IpNet) -> IpNet {
    match net {
        IpNet::V4(v4) => IpNet::V4(v4.trunc()),
        IpNet::V6(v6) => {
            if let Some(v4_addr) = v6.addr().to_ipv4_mapped()
                && v6.prefix_len() >= 96
                && let Ok(v4_net) = Ipv4Net::new(v4_addr, v6.prefix_len() - 96)
            {
                return IpNet::V4(v4_net.trunc());
            }
            IpNet::V6(v6.trunc())
        }
    }
}

/// 解析 IP 或 CIDR 字符串（单个 IP 视为 `/32` 或 `/128`），并归一化为规范 `IpNet`。
pub fn parse_ip_net(raw: &str) -> std::result::Result<IpNet, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("ip or cidr must not be empty".to_string());
    }
    if let Ok(net) = trimmed.parse::<IpNet>() {
        return Ok(canonicalize_ip_net(net));
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(IpNet::from(ip.to_canonical()));
    }
    Err(format!("invalid ip or cidr: {trimmed}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn parse_ip_net_accepts_single_ip_and_cidr() {
        assert_eq!(
            parse_ip_net("10.0.0.1").expect("single v4"),
            "10.0.0.1/32".parse::<IpNet>().expect("cidr")
        );
        assert_eq!(
            parse_ip_net(" 10.0.0.5/24 ").expect("trunc v4"),
            "10.0.0.0/24".parse::<IpNet>().expect("cidr")
        );
        assert_eq!(
            parse_ip_net("2001:db8::1").expect("single v6"),
            "2001:db8::1/128".parse::<IpNet>().expect("cidr")
        );
        assert_eq!(
            parse_ip_net("::ffff:10.0.0.1/120").expect("mapped v6"),
            "10.0.0.0/24".parse::<IpNet>().expect("cidr")
        );
    }

    #[test]
    fn parse_ip_net_rejects_empty_and_invalid() {
        assert!(parse_ip_net("").is_err());
        assert!(parse_ip_net("   ").is_err());
        assert!(parse_ip_net("not-an-ip").is_err());
        assert!(parse_ip_net("10.0.0.1/99").is_err());
    }
}
