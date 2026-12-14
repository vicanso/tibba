#!/bin/bash
# 从本仓库派生一个新项目。
#
# 直接以主应用为模板复制整个仓库后改名，不存在依赖版本 pin 漂移——
# 产物永远就是 CI 验证过的这份代码。
# 派生出的项目保留 workspace 与全部 tibba-* path 依赖，可直接按业务修改源码。
set -euo pipefail

SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

usage() {
    cat <<'EOF'
用法:
  ./scripts/init-project.sh <项目名> <目标目录> [选项]

参数:
  <项目名>     新项目 / 二进制名，须为合法 crate 名（小写字母、数字、-）
  <目标目录>   父目录；项目会创建在 <目标目录>/<项目名>，该路径必须不存在

选项:
  --no-admin   派生纯无头 REST 服务（移除 admin/、embed-admin 及相关构建步骤）
  --dry-run    只打印将要执行的替换，不写任何文件
  -h, --help   显示本帮助

示例:
  ./scripts/init-project.sh my-app ~/github
  ./scripts/init-project.sh my-app ~/github --no-admin

改名范围（仅作用于副本）:
  Cargo.toml        name / default-run / keywords
  src/app_ctx.rs    AppState 的服务名
  src/**/*.rs       tracing target 前缀 "tibba:xxx" → "<项目名>:xxx"
  src/config.rs     配置环境变量前缀 TIBBA_WEB_ → <项目名大写>_WEB_
  src/main.rs       TIBBA_THREADS 前缀
  Dockerfile        镜像内路径、二进制名、运行用户
  entrypoint.sh     默认二进制名
  README.md         环境变量前缀示例
  admin/            包名、页面标题与侧栏品牌名（未传 --no-admin 时）

不改动 tibba-* crate 名——它们是依赖，继续以 path 形式指向副本内的同名目录。
EOF
}

NAME=""
DEST=""
DRY_RUN=0
NO_ADMIN=0

while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help)
            usage
            exit 0
            ;;
        --no-admin) NO_ADMIN=1 ;;
        --dry-run) DRY_RUN=1 ;;
        -*)
            echo "error: 未知选项 $1" >&2
            exit 1
            ;;
        *)
            if [ -z "$NAME" ]; then
                NAME="$1"
            elif [ -z "$DEST" ]; then
                DEST="$1"
            else
                echo "error: 多余参数 $1" >&2
                exit 1
            fi
            ;;
    esac
    shift
done

if [ -z "$NAME" ] || [ -z "$DEST" ]; then
    usage
    exit 1
fi

# crate 名限制：cargo 允许字母数字与 - _，这里收紧为小写开头，避免生成非法包名
if ! printf '%s' "$NAME" | grep -qE '^[a-z][a-z0-9-]*$'; then
    echo "error: 项目名须为小写字母开头，仅含小写字母、数字与 -（当前: ${NAME}）" >&2
    exit 1
fi
if [ "$NAME" = "tibba" ]; then
    echo "error: 项目名不能是 tibba（与被替换的原名相同，改名会无从判断）" >&2
    exit 1
fi

# 目标目录必须不存在：本脚本会写入大量文件，绝不覆盖既有内容
TARGET="${DEST%/}/$NAME"
if [ -e "$TARGET" ]; then
    echo "error: 目标已存在，请换个路径或先移除: $TARGET" >&2
    exit 1
fi

# 环境变量前缀用大写并把 - 换成 _（TIBBA_WEB_ 的同构形式）
UPPER="$(printf '%s' "$NAME" | tr '[:lower:]-' '[:upper:]_')"
# Rust 模块路径标识符用小写并把 - 换成 _（tibba:: 的同构形式）
SNAKE="$(printf '%s' "$NAME" | tr '-' '_')"

echo "源仓库:   $SRC_DIR"
echo "目标:     $TARGET"
echo "项目名:   $NAME"
echo "env 前缀: ${UPPER}_WEB_（原 TIBBA_WEB_）"
echo

if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] 将执行的替换："
    echo "  Cargo.toml:     name/default-run/keywords \"tibba\" → \"$NAME\""
    echo "  src/app_ctx.rs: .with_name(\"tibba\") → .with_name(\"$NAME\")"
    echo "  src/**/*.rs:    \"tibba: → \"$NAME:  （$(grep -rhoE '"tibba:[a-z:_]+"' "$SRC_DIR/src" | wc -l | tr -d ' ') 处 tracing target）"
    echo "  src & tests:    tibba:: → ${SNAKE}::"
    echo "  src/*.rs:       TIBBA_WEB / TIBBA_THREADS → ${UPPER}_*"
    echo "  Dockerfile:     \\btibba\\b → $NAME"
    echo "  entrypoint.sh:  \\btibba\\b → $NAME"
    if [ "$NO_ADMIN" -eq 1 ]; then
        echo "  [--no-admin]:   移除 admin/、src/admin_web.rs、src/bin/export-openapi.rs"
        echo "  [--no-admin]:   清理 Cargo.toml / src/lib.rs / src/router.rs / Makefile / Dockerfile / ci.yml 中的 embed-admin 与前端构建"
    else
        echo "  admin/:         package.json / index.html / app-sidebar.tsx 品牌改名为 ${NAME}（排除 node_modules 与 dist 产物）"
    fi
    echo
    echo "[dry-run] 未写入任何文件。"
    exit 0
fi

mkdir -p "$TARGET"

# 复制仓库：排除构建产物、VCS 元数据及本地密钥文件。用 tar 管道以保留权限（entrypoint.sh 的 +x）
echo "复制仓库（排除 target/ .git/ .env* admin/node_modules admin/dist 产物）..."
tar -C "$SRC_DIR" \
    --exclude='./target' \
    --exclude='./.git' \
    --exclude='./.env' \
    --exclude='./.env.local' \
    --exclude='./.envrc' \
    --exclude='./.DS_Store' \
    --exclude='./admin/node_modules' \
    --exclude='./admin/openapi.json' \
    --exclude='./admin/dist' \
    -cf - . | tar -C "$TARGET" -xf -

cd "$TARGET"

if [ "$NO_ADMIN" -eq 0 ]; then
    mkdir -p admin/dist
    cp "$SRC_DIR/admin/dist/README.md" admin/dist/README.md
fi

echo "改名..."

# 应用自身的包标识
perl -i -pe 's/^name = "tibba"$/name = "'"$NAME"'"/; s/^default-run = "tibba"$/default-run = "'"$NAME"'"/; s/^keywords = \["tibba"\]$/keywords = ["'"$NAME"'"]/' Cargo.toml

# AppState 服务名
perl -i -pe 's/\.with_name\("tibba"\)/.with_name("'"$NAME"'")/' src/app_ctx.rs

# tracing target 前缀。只匹配 "tibba: 这一形式，故不会碰到 tibba-cache 等 crate 名
find src -name '*.rs' -type f -exec perl -i -pe 's/"tibba:/"'"$NAME"':/g' {} +

# 主应用库 crate 引用路径（不改 tibba_auth:: 等独立 crate）
find src tests -name '*.rs' -type f -exec perl -i -pe 's/\btibba::/'"$SNAKE"'::/g' {} +

# 配置环境变量前缀。TIBBA_WEB 后面紧跟 _ 时**不能**在尾部加 \b——`_` 是单词字符，
# \b 不成立，会漏掉 TIBBA_WEB_BASIC_SECRET 这类。故只在头部加边界。
find . \( -name '*.rs' -o -name '*.tsx' -o -name '*.md' -o -name '*.toml' -o -name '.env.example' \) -type f \
    -exec perl -i -pe 's/\bTIBBA_WEB/'"$UPPER"'_WEB/g' {} +

# 运行时环境变量（仅主应用与 README 用到）
find src -name '*.rs' -type f -exec perl -i -pe '
    s/\bTIBBA_THREADS\b/'"$UPPER"'_THREADS/g;
' {} +
perl -i -pe '
    s/\bTIBBA_THREADS\b/'"$UPPER"'_THREADS/g;
' README.md

# 镜像内路径 / 二进制名 / 运行用户。\b 词边界确保不改 tibba-* crate 名
perl -i -pe 's/\btibba\b/'"$NAME"'/g' Dockerfile entrypoint.sh

# 项目自己的 README 标题，避免新项目顶着 tibba 的名字
perl -i -pe 's/^# tibba$/# '"$NAME"'/ if $. == 1' README.md

if [ "$NO_ADMIN" -eq 0 ]; then
    perl -i -pe 's/"name": "tibba-admin"/"name": "'"$NAME"'-admin"/' admin/package.json
    perl -i -pe 's/<title>tibba 运维台<\/title>/<title>'"$NAME"' 运维台<\/title>/' admin/index.html
    perl -i -pe 's/>tibba</>'"$NAME"'</' admin/src/components/app-sidebar.tsx
else
    echo "剥离 admin/ 与 embed-admin（--no-admin）..."
    rm -rf admin src/admin_web.rs src/bin/export-openapi.rs
    perl -i -pe '
        s/full = \["otel", "embed-admin"\]/full = ["otel"]/;
        $_ = "" if /embed-admin|rust-embed|admin\/dist/;
    ' Cargo.toml
    perl -i -ne 'print unless /^pub mod admin_web;$/' src/lib.rs
    perl -0777 -i -pe 's/\s*let app = crate::openapi::mount_swagger\(app, params\.prefix\);\n\s*\/\/[^\n]*\n\s*crate::admin_web::mount_admin_web\(app, params\.prefix\)/\n    Ok(crate::openapi::mount_swagger(app, params.prefix))/' src/router.rs
    perl -i -ne 'print unless m{^!?admin/}' .gitignore
    perl -0777 -i -pe '
        s/ \[flags=--no-admin\]//g;
        s/ \$\(flags\)//g;
        s/ openapi openapi-types admin-build release-embed//g;
        s/\n# 导出 OpenAPI.*//s;
    ' Makefile
    printf '\n' >> Makefile
    cat > Dockerfile <<EOF
# syntax=docker/dockerfile:1
# 多阶段：Rust 编译 → debian-slim 运行时

FROM rust:1.98.1 AS builder
ARG GIT_COMMIT_ID
WORKDIR /$NAME

RUN apt-get update \\
    && apt-get install -y --no-install-recommends ca-certificates \\
    && rm -rf /var/lib/apt/lists/*

COPY . .

RUN echo "\$GIT_COMMIT_ID" | cut -c1-7 > configs/commit_id.txt \\
    && make release \\
    && ls -lh target/release/$NAME \\
    && (strip target/release/$NAME || true)

FROM debian:bookworm-slim

RUN apt-get update \\
    && apt-get install -y --no-install-recommends ca-certificates \\
    && rm -rf /var/lib/apt/lists/* \\
    && useradd --system --uid 10001 --home-dir /home/$NAME --create-home $NAME

COPY --from=builder /$NAME/target/release/$NAME /usr/local/bin/$NAME
COPY --from=builder /$NAME/entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh /usr/local/bin/$NAME

USER $NAME
ENTRYPOINT ["/entrypoint.sh"]
CMD ["$NAME"]
EOF
    perl -0777 -i -pe '
        s/\n      - name: Setup Node\.js\n.*?(?=\n      - name: Cache cargo)/\n/s;
        s/\n      - name: admin openapi contract, lint & build\n.*?(?=\n      - name: cargo fmt --check)/\n/s;
    ' .github/workflows/ci.yml
fi

echo
echo "项目 '$NAME' 已创建于 '$TARGET'"
cat <<EOF

接下来:
  cd $TARGET
  git init && git add -A && git commit -m "init from tibba"

  # 数据库（PostgreSQL）：创建库即可，启动时自动应用 migrations/
  createdb <db>

  # 配置：至少覆盖密钥与连接串（详见 README.md）
  export ${UPPER}_WEB_BASIC_SECRET='<不少于 32 字符的随机串>'
  export ${UPPER}_WEB_DATABASE_URI='postgres://...'
  export ${UPPER}_WEB_REDIS_URI='redis://...'

  cargo run

说明:
  - 副本保留了 workspace 与全部 tibba-* path 依赖，可直接改框架与业务源码。
  - 删除示例资源与更多结构说明见 docs/scaffold.md。
EOF
