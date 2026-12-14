export function formatDateTime(iso?: string | null): string {
  if (!iso) {
    return "-";
  }
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return iso;
  }
  return new Intl.DateTimeFormat("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  }).format(date);
}

export function formatError(err: unknown): string {
  if (err instanceof Error && err.message) {
    return err.message;
  }
  if (typeof err === "string" && err) {
    return err;
  }
  return "请求失败，请稍后重试";
}

export function permissionGrants(
  granted: string[] | null | undefined,
  required: string,
): boolean {
  if (!granted || granted.length === 0 || !required) {
    return false;
  }
  return granted.some((perm) => {
    if (perm === "*") {
      return true;
    }
    if (perm.endsWith(":*")) {
      const prefix = perm.slice(0, -1);
      return required.startsWith(prefix);
    }
    return perm === required;
  });
}
