# tibba 是模板仓库，不是发布到 crates.io 的框架

tibba 曾同时具备两种形态：`init-project.sh` 整体复制出派生项目，以及 `publish.sh` 把各 `tibba-*` crate 分批发布到 crates.io。我们只保留模板形态：派生项目复制整个 workspace，以 path 依赖直接修改 `tibba-*` 代码；不再发布 crate，也不维护语义化版本与向后兼容。

## Consequences

- 主应用 `src/` 中没有真实调用方的 crate、模块或 feature 视为腐烂源：要么让主应用真实使用，要么删除。据此删除了 `tibba-opendal` 与 `tibba-cache` 的两级缓存/失效广播。
- 仍保留多 crate 拆分而不合并：crate 边界由编译器强制分层，并有利于增量与并行编译。合并是可逆的，留待以后再议。
