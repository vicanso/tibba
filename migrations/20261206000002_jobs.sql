-- Postgres 异步任务队列表（与 tibba_model::job::JOBS_SCHEMA_SQL 保持一致）

CREATE TABLE IF NOT EXISTS jobs (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    queue VARCHAR(64) NOT NULL DEFAULT 'default',
    job_type VARCHAR(128) NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    status SMALLINT NOT NULL DEFAULT 0,
    attempts INT NOT NULL DEFAULT 0,
    max_attempts INT NOT NULL DEFAULT 25,
    run_at TIMESTAMP NOT NULL DEFAULT now(),
    locked_at TIMESTAMP DEFAULT NULL,
    locked_by VARCHAR(64) DEFAULT NULL,
    last_error TEXT DEFAULT NULL,
    created TIMESTAMP NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_jobs_claim
    ON jobs (run_at)
    WHERE status = 0;

CREATE INDEX IF NOT EXISTS idx_jobs_reap
    ON jobs (locked_at)
    WHERE status = 1;
