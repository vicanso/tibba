-- Tibba REST 脚手架初始化基线迁移
-- 仅包含精简后的 users 表（用户认证与基础资料）

CREATE TABLE IF NOT EXISTS users (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    status SMALLINT NOT NULL DEFAULT 1,
    account VARCHAR(255) NOT NULL,
    password VARCHAR(255) NOT NULL,
    roles JSONB NOT NULL DEFAULT '[]',
    "groups" JSONB NOT NULL DEFAULT '[]',
    nickname VARCHAR(100) DEFAULT NULL,
    phone VARCHAR(64) DEFAULT NULL,
    remark VARCHAR(255) NOT NULL DEFAULT '',
    email VARCHAR(255) NOT NULL DEFAULT '',
    avatar VARCHAR(1024) NOT NULL DEFAULT '',
    last_login_at TIMESTAMP DEFAULT NULL,
    created TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    modified TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    deleted_at TIMESTAMP DEFAULT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS user_account
    ON users (account)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_users_deleted_at
    ON users (deleted_at);

COMMENT ON TABLE users IS '用户表';
COMMENT ON COLUMN users.status IS '状态：1=启用，0=禁用';
COMMENT ON COLUMN users.account IS '登录账号';
COMMENT ON COLUMN users.password IS 'Argon2id 密码哈希';
COMMENT ON COLUMN users.roles IS '角色列表（JSON 数组）';
COMMENT ON COLUMN users."groups" IS '用户组列表（JSON 数组）';
COMMENT ON COLUMN users.deleted_at IS '软删除时间';
