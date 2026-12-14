import type { components, paths } from "./schema";

export type Schemas = components["schemas"];
export type UserMeResp = Schemas["UserMeResp"];
export type LoginChallengeResp = Schemas["LoginChallengeResp"];
export type LoginParams = Schemas["LoginParams"];
export type RegisterParams = Schemas["RegisterParams"];
export type RegisterResp = Schemas["RegisterResp"];
export type UpdateProfileParams = Schemas["UpdateProfileParams"];
export type ChangePasswordParams = Schemas["ChangePasswordParams"];
export type AdminUserInfo = Schemas["AdminUserInfo"];
export type AdminUserListResp = Schemas["AdminUserListResp"];
export type AdminUserListQuery = NonNullable<
  paths["/admin/users"]["get"]["parameters"]["query"]
>;
export type UpdateUserStatusParams = Schemas["UpdateUserStatusParams"];
export type UpdateUserRolesParams = Schemas["UpdateUserRolesParams"];
export type AppInfo = Schemas["AppInfo"];
export type AppListResp = Schemas["AppListResp"];
export type AppListQuery = NonNullable<
  paths["/apps"]["get"]["parameters"]["query"]
>;
export type CreateAppParams = Schemas["CreateAppParams"];
export type CreateAppResp = Schemas["CreateAppResp"];
export type UpdateAppParams = Schemas["UpdateAppParams"];
export type RotateSecretResp = Schemas["RotateSecretResp"];
export type JobQueueStatsResp = Schemas["JobQueueStatsResp"];
export type DeadJobInfo = Schemas["DeadJobInfo"];
export type DeadJobListResp = Schemas["DeadJobListResp"];
export type DeadJobListQuery = NonNullable<
  paths["/admin/jobs/dead"]["get"]["parameters"]["query"]
>;

const CSRF_COOKIE_NAME = "csrf_token";
const CSRF_HEADER_NAME = "X-CSRF-Token";
const SAFE_METHODS = new Set(["GET", "HEAD", "OPTIONS"]);
const CSRF_RETRY_SUB_CATEGORIES = new Set([
  "csrf_cookie_missing",
  "csrf_header_missing",
  "csrf_mismatch",
]);

export class ApiError extends Error {
  status: number;
  category?: string;
  subCategory?: string;
  extra?: unknown;

  constructor(
    status: number,
    message: string,
    opts?: {
      category?: string;
      subCategory?: string;
      extra?: unknown;
    },
  ) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.category = opts?.category;
    this.subCategory = opts?.subCategory;
    this.extra = opts?.extra;
  }
}

function readCsrfCookie(): string {
  if (typeof document === "undefined") {
    return "";
  }
  const prefix = `${CSRF_COOKIE_NAME}=`;
  const parts = document.cookie.split(";");
  for (const part of parts) {
    const trimmed = part.trim();
    if (trimmed.startsWith(prefix)) {
      return decodeURIComponent(trimmed.slice(prefix.length));
    }
  }
  return "";
}

let csrfPromise: Promise<string> | null = null;

async function ensureCsrfToken(forceRefresh = false): Promise<string> {
  if (!forceRefresh) {
    const existing = readCsrfCookie();
    if (existing) {
      return existing;
    }
  }
  if (!csrfPromise) {
    csrfPromise = fetch("/api/csrf/token", {
      method: "GET",
      credentials: "same-origin",
    })
      .then(async (res) => {
        if (!res.ok) {
          throw new ApiError(res.status, "获取 CSRF Token 失败");
        }
        const data = (await res.json()) as { token?: string };
        return data.token || readCsrfCookie();
      })
      .finally(() => {
        csrfPromise = null;
      });
  }
  return csrfPromise;
}

function buildUrl(
  path: string,
  query?: Record<string, string | number | boolean | undefined | null>,
): string {
  const normalized = path.startsWith("/api/") ? path : `/api${path}`;
  if (!query) {
    return normalized;
  }
  const params = new URLSearchParams();
  for (const [key, val] of Object.entries(query)) {
    if (val === undefined || val === null || val === "") {
      continue;
    }
    params.set(key, String(val));
  }
  const qs = params.toString();
  return qs ? `${normalized}?${qs}` : normalized;
}

interface RequestOptions {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  query?: Record<string, string | number | boolean | undefined | null>;
  body?: unknown;
  responseType?: "json" | "text" | "void";
}

async function apiFetch<T>(
  path: string,
  options: RequestOptions = {},
  retriedCsrf = false,
): Promise<T> {
  const method = (options.method ?? "GET").toUpperCase();
  const headers = new Headers();
  if (options.body !== undefined) {
    headers.set("Content-Type", "application/json");
  }
  if (!SAFE_METHODS.has(method)) {
    const token = await ensureCsrfToken(false);
    if (token) {
      headers.set(CSRF_HEADER_NAME, token);
    }
  }

  const res = await fetch(buildUrl(path, options.query), {
    method,
    headers,
    credentials: "same-origin",
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });

  if (!res.ok) {
    let payload: {
      message?: string;
      category?: string;
      sub_category?: string;
      extra?: unknown;
    } | null = null;
    try {
      const contentType = res.headers.get("content-type") ?? "";
      if (contentType.includes("application/json")) {
        payload = (await res.json()) as typeof payload;
      } else {
        const text = await res.text();
        if (text) {
          payload = { message: text };
        }
      }
    } catch {
      payload = null;
    }

    if (
      res.status === 403 &&
      payload?.sub_category &&
      CSRF_RETRY_SUB_CATEGORIES.has(payload.sub_category) &&
      !retriedCsrf
    ) {
      await ensureCsrfToken(true);
      return apiFetch<T>(path, options, true);
    }

    throw new ApiError(
      res.status,
      payload?.message || `请求失败（HTTP ${res.status}）`,
      {
        category: payload?.category,
        subCategory: payload?.sub_category,
        extra: payload?.extra,
      },
    );
  }

  if (options.responseType === "void" || res.status === 204) {
    return undefined as T;
  }
  if (options.responseType === "text") {
    return (await res.text()) as T;
  }
  const text = await res.text();
  if (!text) {
    return undefined as T;
  }
  return JSON.parse(text) as T;
}

export const api = {
  // 健康探针
  healthz: () => apiFetch<string>("/healthz", { responseType: "text" }),
  readyz: () => apiFetch<string>("/readyz", { responseType: "text" }),

  // 用户认证与自身资料
  me: () => apiFetch<UserMeResp>("/users/me"),
  loginChallenge: () =>
    apiFetch<LoginChallengeResp>("/users/login/challenge"),
  login: (body: LoginParams) =>
    apiFetch<UserMeResp>("/users/login", { method: "POST", body }),
  register: (body: RegisterParams) =>
    apiFetch<RegisterResp>("/users/register", { method: "POST", body }),
  refreshSession: () =>
    apiFetch<void>("/users/refresh", {
      method: "PATCH",
      responseType: "void",
    }),
  logout: () =>
    apiFetch<void>("/users/logout", {
      method: "DELETE",
      responseType: "void",
    }),
  updateProfile: (body: UpdateProfileParams) =>
    apiFetch<void>("/users/profile", {
      method: "PATCH",
      body,
      responseType: "void",
    }),
  changePassword: (body: ChangePasswordParams) =>
    apiFetch<void>("/users/password", {
      method: "PATCH",
      body,
      responseType: "void",
    }),

  // 管理员：用户管控
  listUsers: (query: AdminUserListQuery) =>
    apiFetch<AdminUserListResp>("/admin/users", { query }),
  updateUserStatus: (id: number, body: UpdateUserStatusParams) =>
    apiFetch<void>(`/admin/users/${id}/status`, {
      method: "PATCH",
      body,
      responseType: "void",
    }),
  updateUserRoles: (id: number, body: UpdateUserRolesParams) =>
    apiFetch<void>(`/admin/users/${id}/roles`, {
      method: "PUT",
      body,
      responseType: "void",
    }),
  revokeUserSessions: (id: number) =>
    apiFetch<void>(`/admin/users/${id}/sessions`, {
      method: "DELETE",
      responseType: "void",
    }),

  // 应用凭证管理
  listApps: (query: AppListQuery) =>
    apiFetch<AppListResp>("/apps", { query }),
  createApp: (body: CreateAppParams) =>
    apiFetch<CreateAppResp>("/apps", { method: "POST", body }),
  updateApp: (appId: string, body: UpdateAppParams) =>
    apiFetch<AppInfo>(`/apps/${encodeURIComponent(appId)}`, {
      method: "PATCH",
      body,
    }),
  rotateAppSecret: (appId: string) =>
    apiFetch<RotateSecretResp>(
      `/apps/${encodeURIComponent(appId)}/secret`,
      { method: "POST" },
    ),
  deleteApp: (appId: string) =>
    apiFetch<void>(`/apps/${encodeURIComponent(appId)}`, {
      method: "DELETE",
      responseType: "void",
    }),

  // 管理员：任务与死信
  getJobStats: () => apiFetch<JobQueueStatsResp>("/admin/jobs/stats"),
  listDeadJobs: (query: DeadJobListQuery) =>
    apiFetch<DeadJobListResp>("/admin/jobs/dead", { query }),
  retryDeadJob: (id: number) =>
    apiFetch<void>(`/admin/jobs/dead/${id}/retry`, {
      method: "POST",
      responseType: "void",
    }),
  purgeDeadJob: (id: number) =>
    apiFetch<void>(`/admin/jobs/dead/${id}`, {
      method: "DELETE",
      responseType: "void",
    }),
};
