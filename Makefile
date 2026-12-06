bump:
	@test -n "$(v)" || (echo "用法: make bump v=0.2.0" && exit 1)
	./bump_version.sh $(v)

# 发布到 crates.io：make publish / make publish p=core / make publish p=standard / make publish p=tibba-error
publish:
	./scripts/publish.sh $(p)

# 派生新项目：复制本仓库并改名（详见 docs/scaffold.md）
# make init name=my-app dest=~/github
init:
	@test -n "$(name)" || (echo "用法: make init name=my-app dest=~/github" && exit 1)
	@test -n "$(dest)" || (echo "用法: make init name=my-app dest=~/github" && exit 1)
	./scripts/init-project.sh $(name) $(dest)

lint:
	cargo clippy --workspace --all-targets --all-features -- --deny=warnings

fmt:
	cargo fmt --all

# 本地开发运行（使用 bacon，RUST_ENV=dev 时自动加载 .env.local，支持 make dev features=otel 按需开启特性）
dev:
	bacon run $(if $(features),--features $(features),)

# 本地开发运行（启用 full 全部可选特性）
dev-full:
	bacon run --features full

# 直接通过 cargo run 启动本地开发服务（默认 RUST_ENV=dev，自动加载 .env.local）
run:
	RUST_ENV=$${RUST_ENV:-dev} cargo run $(if $(features),--features $(features),)

.PHONY: bump publish init lint fmt dev dev-full run mermaid release

mermaid:
	cargo run --bin generate-mermaid
	@echo "updated docs/modules.md"

release:
	cargo build --release
