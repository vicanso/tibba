-- 示例业务资源表：notes

CREATE TABLE IF NOT EXISTS notes (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    title VARCHAR(200) NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    created_by VARCHAR(80) NOT NULL,
    status SMALLINT NOT NULL DEFAULT 1,
    created TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    modified TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    deleted_at TIMESTAMP DEFAULT NULL
);

CREATE INDEX IF NOT EXISTS idx_notes_deleted_at
    ON notes (deleted_at);

CREATE INDEX IF NOT EXISTS idx_notes_created_by
    ON notes (created_by)
    WHERE deleted_at IS NULL;

COMMENT ON TABLE notes IS '示例笔记表（展示 CRUD、软删除、权限控制、幂等与事务性任务入队）';
COMMENT ON COLUMN notes.created_by IS '创建者主体 scope_key（user:<id> 或 app:<app_id>）';
