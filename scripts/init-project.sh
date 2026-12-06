#!/bin/bash
# 从本仓库派生一个新项目。
#
# 直接以主应用为模板复制整个仓库后改名，不存在依赖版本 pin 漂移——
# 产物永远就是 CI 验证过的这份代码。
# 派生出的项目保留 workspace 与全部 tibba-* path 依赖，可直接修改框架本身。
#
# 若你想要的是「只依赖已发布 crate 的独立项目」，见 docs/scaffold.md。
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
  --dry-run    只打印将要执行的替换，不写任何文件
  -h, --help   显示本帮助

示例:
  ./scripts/init-project.sh my-app ~/github

改名范围（仅作用于副本）:
  Cargo.toml        name / default-run / keywords
  src/app_ctx.rs    AppState 的服务名
  src/**/*.rs       tracing target 前缀 "tibba:xxx" → "<项目名>:xxx"
  src/config.rs     配置环境变量前缀 TIBBA_WEB__ → <项目名大写>_WEB__
  src/main.rs       TIBBA_THREADS 前缀
  Dockerfile        镜像内路径、二进制名、运行用户
  entrypoint.sh     默认二进制名
  README.md         环境变量前缀示例

不改动 tibba-* crate 名——它们是依赖，继续以 path 形式指向副本内的同名目录。
EOF
}

NAME=""
DEST=""
DRY_RUN=0

while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help)
            usage
            exit 0
            ;;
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

# 环境变量前缀用大写并把 - 换成 _（TIBBA_WEB__ 的同构形式）
UPPER="$(printf '%s' "$NAME" | tr '[:lower:]-' '[:upper:]_')"
# Rust 模块路径标识符用小写并把 - 换成 _（tibba:: 的同构形式）
SNAKE="$(printf '%s' "$NAME" | tr '-' '_')"

echo "源仓库:   $SRC_DIR"
echo "目标:     $TARGET"
echo "项目名:   $NAME"
echo "env 前缀: ${UPPER}_WEB__（原 TIBBA_WEB__）"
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
    echo
    echo "[dry-run] 未写入任何文件。"
    exit 0
fi

mkdir -p "$TARGET"

# 复制仓库：排除构建产物、VCS 元数据及本地密钥文件。用 tar 管道以保留权限（entrypoint.sh 的 +x）
echo "复制仓库（排除 target/ .git/ .env*）..."
tar -C "$SRC_DIR" \
    --exclude='./target' \
    --exclude='./.git' \
    --exclude='./.env' \
    --exclude='./.env.local' \
    --exclude='./.envrc' \
    --exclude='./.DS_Store' \
    -cf - . | tar -C "$TARGET" -xf -

cd "$TARGET"

echo "改名..."

# 应用自身的包标识
perl -i -pe 's/^name = "tibba"$/name = "'"$NAME"'"/; s/^default-run = "tibba"$/default-run = "'"$NAME"'"/; s/^keywords = \["tibba"\]$/keywords = ["'"$NAME"'"]/' Cargo.toml

# AppState 服务名
perl -i -pe 's/\.with_name\("tibba"\)/.with_name("'"$NAME"'")/' src/app_ctx.rs

# tracing target 前缀。只匹配 "tibba: 这一形式，故不会碰到 tibba-cache 等 crate 名
find src -name '*.rs' -type f -exec perl -i -pe 's/"tibba:/"'"$NAME"':/g' {} +

# 主应用库 crate 引用路径（不改 tibba_auth:: 等独立 crate）
find src tests -name '*.rs' -type f -exec perl -i -pe 's/\btibba::/'"$SNAKE"'::/g' {} +

# 配置环境变量前缀。TIBBA_WEB 后面紧跟 __ 时**不能**在尾部加 \b——`_` 是单词字符，
# \b 不成立，会漏掉 TIBBA_WEB__BASIC__SECRET 这类。故只在头部加边界。
find . \( -name '*.rs' -o -name '*.md' -o -name '*.toml' -o -name '.env.example' \) -type f \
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

echo
echo "项目 '$NAME' 已创建于 '$TARGET'"
cat <<EOF

接下来:
  cd $TARGET
  git init && git add -A && git commit -m "init from tibba"

  # 数据库（PostgreSQL）：创建库即可，启动时自动应用 migrations/
  createdb <db>

  # 配置：至少覆盖密钥与连接串（详见 README.md）
  export ${UPPER}_WEB__BASIC__SECRET='<不少于 32 字符的随机串>'
  export ${UPPER}_WEB__DATABASE__URI='postgres://...'
  export ${UPPER}_WEB__REDIS__URI='redis://...'

  cargo run

说明:
  - 副本保留了 workspace 与全部 tibba-* path 依赖，可直接改框架源码。
  - 若只想要依赖已发布 crate 的独立项目，见 docs/scaffold.md。
EOF
