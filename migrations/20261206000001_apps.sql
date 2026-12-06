-- 应用凭证表（内部系统间 HMAC 签名认证）

CREATE TABLE IF NOT EXISTS apps (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    app_id VARCHAR(64) NOT NULL,
    name VARCHAR(128) NOT NULL,
    secret_ciphertext TEXT NOT NULL,
    permissions JSONB NOT NULL DEFAULT '[]',
    allowed_ips JSONB NOT NULL DEFAULT '[]',
    status SMALLINT NOT NULL DEFAULT 1,
    remark VARCHAR(255) NOT NULL DEFAULT '',
    created_by BIGINT NOT NULL,
    last_used_at TIMESTAMP DEFAULT NULL,
    created TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    modified TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    deleted_at TIMESTAMP DEFAULT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_apps_app_id_active
    ON apps (app_id)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_apps_deleted_at
    ON apps (deleted_at);

COMMENT ON TABLE apps IS '应用凭证表';
COMMENT ON COLUMN apps.app_id IS '应用唯一标识（app_ 前缀）';
COMMENT ON COLUMN apps.secret_ciphertext IS '使用 SecretCipher 加密的 app_secret';
COMMENT ON COLUMN apps.permissions IS '直接绑定的权限码列表（JSON 数组）';
COMMENT ON COLUMN apps.allowed_ips IS '允许调用的来源 CIDR 列表（JSON 数组，非空）';
COMMENT ON COLUMN apps.status IS '状态：1=启用，0=禁用';
COMMENT ON COLUMN apps.deleted_at IS '软删除时间';
