import { useState, type FormEvent } from "react";
import { Link, useNavigate } from "react-router";
import { Loader2Icon, UserPlusIcon } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/api/client";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { usePageBreadcrumb } from "@/context/breadcrumb-context";
import { formatError } from "@/lib/format";
import { sha256Hex } from "@/lib/sha256";

const STRICT_ACCOUNT_RE = /^[A-Za-z0-9][A-Za-z0-9_.-]*$/;

export default function SignUp() {
  usePageBreadcrumb([{ title: "注册账号" }]);
  const navigate = useNavigate();

  const [account, setAccount] = useState("");
  const [password, setPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = account.trim();
    if (
      !trimmed ||
      !STRICT_ACCOUNT_RE.test(trimmed) ||
      trimmed.includes("..") ||
      trimmed.endsWith(".")
    ) {
      toast.error(
        "账号须以字母或数字开头，仅含字母、数字、下划线、连字符或单点号",
      );
      return;
    }
    if (password.length < 6) {
      toast.error("密码长度至少 6 位");
      return;
    }
    if (password !== confirmPassword) {
      toast.error("两次输入的密码不一致");
      return;
    }

    setSubmitting(true);
    try {
      const passwordHash = await sha256Hex(password);
      await api.register({ account: trimmed, password: passwordHash });
      toast.success(
        "注册成功，请登录（若已在 basic.super_admins 中预配置，登录后即拥有超管权限）",
      );
      navigate(`/login?account=${encodeURIComponent(trimmed)}`);
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="flex w-full items-center justify-center p-6 md:p-10">
      <Card className="w-full max-w-sm">
        <CardHeader>
          <CardTitle className="text-xl">注册用户</CardTitle>
          <CardDescription>
            默认不授予管理角色；若账号已预配置在{" "}
            <code className="font-mono text-xs">basic.super_admins</code>{" "}
            中则注册后直接授予{" "}
            <code className="font-mono text-xs">su</code>（后加入配置的账号重启服务即可生效）
          </CardDescription>
        </CardHeader>
        <form onSubmit={handleSubmit}>
          <CardContent className="space-y-4">
            <div className="space-y-2">
              <Label htmlFor="signup-account">账号</Label>
              <Input
                id="signup-account"
                autoComplete="username"
                placeholder="例如 admin_ops"
                value={account}
                onChange={(e) => setAccount(e.target.value)}
                disabled={submitting}
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor="signup-password">密码</Label>
              <Input
                id="signup-password"
                type="password"
                autoComplete="new-password"
                placeholder="至少 6 位"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                disabled={submitting}
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor="signup-confirm">确认密码</Label>
              <Input
                id="signup-confirm"
                type="password"
                autoComplete="new-password"
                placeholder="再次输入密码"
                value={confirmPassword}
                onChange={(e) => setConfirmPassword(e.target.value)}
                disabled={submitting}
              />
            </div>
          </CardContent>
          <CardFooter className="mt-4 flex flex-col gap-3">
            <Button type="submit" className="w-full" disabled={submitting}>
              {submitting ? (
                <Loader2Icon className="animate-spin" />
              ) : (
                <UserPlusIcon />
              )}
              注册
            </Button>
            <div className="text-center text-sm text-muted-foreground">
              已有账号？{" "}
              <Link
                to="/login"
                className="text-foreground underline underline-offset-4"
              >
                返回登录
              </Link>
            </div>
          </CardFooter>
        </form>
      </Card>
    </div>
  );
}
