# admin 前端构建产物目录

本目录供：

1. **Vite 构建输出**（`cd admin && npm run build` → `index.html`、`assets/*`）
2. **Rust `rust-embed`**（`src/admin_web.rs` 的 `#[folder = "admin/dist/"]`）

`rust-embed` 在**编译期**要求该目录存在。因此仓库中保留本 `README.md` 作为占位，确保 CI / 未先构建前端时 `cargo check --all-features` 仍可通过。

## 注意

- 除本 README 外的构建产物默认不入库（见根 `.gitignore`）
- 仅开启 `embed-admin` 但未构建前端（缺少 `index.html`）时，`/admin` 会返回 404
