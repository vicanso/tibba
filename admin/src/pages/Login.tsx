import { useState, type FormEvent } from "react";
import { Link, useNavigate, useSearchParams } from "react-router";
import { Loader2Icon, LogInIcon } from "lucide-react";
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
import { useAuth } from "@/context/auth-context";
import { usePageBreadcrumb } from "@/context/breadcrumb-context";
import { formatError } from "@/lib/format";
import { sha256Hex } from "@/lib/sha256";

export default function Login() {
  usePageBreadcrumb([{ title: "登录" }]);
  const [searchParams] = useSearchParams();
  const navigate = useNavigate();
  const { refreshUser } = useAuth();

  const [account, setAccount] = useState(
    () => searchParams.get("account") ?? "",
  );
  const [password, setPassword] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = account.trim();
    if (!trimmed || !password) {
      toast.error("请输入账号和密码");
      return;
    }
    setSubmitting(true);
    try {
      const challenge = await api.loginChallenge();
      const passwordHash = await sha256Hex(password);
      await api.login({
        ts: challenge.ts,
        challenge: challenge.challenge,
        hash: challenge.hash,
        account: trimmed,
        password: passwordHash,
        transport: "cookie",
      });
      await refreshUser();
      toast.success("登录成功");
      navigate("/");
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
          <CardTitle className="text-xl">登录运维台</CardTitle>
          <CardDescription>
            使用用户账号登录；登录采用一次性挑战防重放与 HttpOnly Cookie 会话
          </CardDescription>
        </CardHeader>
        <form onSubmit={handleSubmit}>
          <CardContent className="space-y-4">
            <div className="space-y-2">
              <Label htmlFor="login-account">账号</Label>
              <Input
                id="login-account"
                autoComplete="username"
                placeholder="请输入账号"
                value={account}
                onChange={(e) => setAccount(e.target.value)}
                disabled={submitting}
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor="login-password">密码</Label>
              <Input
                id="login-password"
                type="password"
                autoComplete="current-password"
                placeholder="请输入密码"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                disabled={submitting}
              />
            </div>
          </CardContent>
          <CardFooter className="mt-4 flex flex-col gap-3">
            <Button type="submit" className="w-full" disabled={submitting}>
              {submitting ? (
                <Loader2Icon className="animate-spin" />
              ) : (
                <LogInIcon />
              )}
              登录
            </Button>
            <div className="text-center text-sm text-muted-foreground">
              还没有账号？{" "}
              <Link
                to="/sign-up"
                className="text-foreground underline underline-offset-4"
              >
                去注册
              </Link>
            </div>
          </CardFooter>
        </form>
      </Card>
    </div>
  );
}
