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

//! 将合并后的 OpenAPI 文档写出到文件，供 `admin/` 生成 TypeScript 类型契约。
//!
//! ```bash
//! cargo run --bin export-openapi -- admin/openapi.json
//! ```

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "admin/openapi.json".to_string());
    let prefix = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "/api".to_string());

    let doc = tibba::openapi::build_openapi(Some(&prefix));
    let mut json = serde_json::to_string_pretty(&doc).expect("serialize openapi");
    json.push('\n');
    if let Some(parent) = std::path::Path::new(&path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .unwrap_or_else(|e| panic!("create parent dir {}: {e}", parent.display()));
    }
    std::fs::write(&path, json).unwrap_or_else(|e| panic!("write {path}: {e}"));
    eprintln!("wrote OpenAPI to {path}");
}
