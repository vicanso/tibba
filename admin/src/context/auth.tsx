import { useCallback, useEffect, useMemo, useState } from "react";
import { api, type UserMeResp } from "@/api/client";
import { AuthContext } from "@/context/auth-context";
import { permissionGrants } from "@/lib/format";

export function AuthProvider({ children }: { children: React.ReactNode }) {
  const [user, setUser] = useState<UserMeResp | null>(null);
  const [initialized, setInitialized] = useState(false);

  const refreshUser = useCallback(async () => {
    try {
      const me = await api.me();
      const loggedIn = Boolean(me && me.account);
      const next = loggedIn ? me : null;
      setUser(next);
      return next;
    } catch {
      setUser(null);
      return null;
    } finally {
      setInitialized(true);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    void api
      .me()
      .then((me) => {
        if (cancelled) return;
        const loggedIn = Boolean(me && me.account);
        setUser(loggedIn ? me : null);
        if (loggedIn && me.can_renew && me.expired_at) {
          const remaining = new Date(me.expired_at).getTime() - Date.now();
          if (remaining > 0 && remaining < 24 * 3600 * 1000) {
            void api.refreshSession().catch(() => {});
          }
        }
      })
      .catch(() => {
        if (!cancelled) {
          setUser(null);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setInitialized(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const logout = useCallback(async () => {
    await api.logout();
    setUser(null);
  }, []);

  const hasPermission = useCallback(
    (required: string) => permissionGrants(user?.permissions, required),
    [user?.permissions],
  );

  const hasAnyAdminAccess = useMemo(
    () =>
      hasPermission("user:read") ||
      hasPermission("app:read") ||
      hasPermission("job:read"),
    [hasPermission],
  );

  const value = useMemo(
    () => ({
      user,
      initialized,
      refreshUser,
      logout,
      hasPermission,
      hasAnyAdminAccess,
    }),
    [
      user,
      initialized,
      refreshUser,
      logout,
      hasPermission,
      hasAnyAdminAccess,
    ],
  );

  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}
