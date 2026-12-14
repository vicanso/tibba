bump:
	@test -n "$(v)" || (echo "用法: make bump v=0.2.0" && exit 1)
	./bump_version.sh $(v)

# 派生新项目：复制本仓库并改名（详见 docs/scaffold.md）
# make init name=my-app dest=~/github [flags=--no-admin]
init:
	@test -n "$(name)" || (echo "用法: make init name=my-app dest=~/github [flags=--no-admin]" && exit 1)
	@test -n "$(dest)" || (echo "用法: make init name=my-app dest=~/github [flags=--no-admin]" && exit 1)
	./scripts/init-project.sh $(name) $(dest) $(flags)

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

.PHONY: bump init lint fmt dev dev-full run mermaid release deps-up deps-down test openapi openapi-types admin-build release-embed

deps-up:
	docker compose up -d --wait

deps-down:
	docker compose down

test:
	cargo test --workspace --all-features

mermaid:
	cargo run --bin generate-mermaid
	@echo "updated docs/modules.md"

release:
	cargo build --release

# 导出 OpenAPI 规格供 admin 生成 TypeScript 类型契约
openapi:
	cargo run --bin export-openapi -- admin/openapi.json

openapi-types: openapi
	cd admin && npm run gen:api

admin-build:
	cd admin && npm run build

# 构建内置运维台并内嵌进发布二进制（挂载于 /admin）
release-embed: admin-build
	cargo build --release --features embed-admin
