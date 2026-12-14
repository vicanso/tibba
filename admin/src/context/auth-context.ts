import { createContext, useContext } from "react";
import type { UserMeResp } from "@/api/client";

export interface AuthContextValue {
  user: UserMeResp | null;
  initialized: boolean;
  refreshUser: () => Promise<UserMeResp | null>;
  logout: () => Promise<void>;
  hasPermission: (required: string) => boolean;
  hasAnyAdminAccess: boolean;
}

export const AuthContext = createContext<AuthContextValue | null>(null);

export function useAuth(): AuthContextValue {
  const ctx = useContext(AuthContext);
  if (!ctx) {
    throw new Error("useAuth must be used inside AuthProvider");
  }
  return ctx;
}
