import { useCallback, useEffect, useState } from "react";
import { Link } from "react-router";
import {
  ActivityIcon,
  CheckIcon,
  CopyIcon,
  KeyRoundIcon,
  RefreshCwIcon,
  ServerIcon,
  ShieldAlertIcon,
  ShieldIcon,
  UserIcon,
  UsersIcon,
} from "lucide-react";
import { toast } from "sonner";
import { api, type JobQueueStatsResp } from "@/api/client";
import { Loading } from "@/components/loading";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { useAuth } from "@/context/auth-context";
import { usePageBreadcrumb } from "@/context/breadcrumb-context";
import { formatError } from "@/lib/format";

interface ProbeState {
  healthzOk: boolean;
  readyzOk: boolean;
  readyzMessage: string;
}

export default function Home() {
  usePageBreadcrumb([{ title: "总览" }]);
  const { user, initialized, hasPermission, hasAnyAdminAccess, refreshUser } =
    useAuth();

  const [probe, setProbe] = useState<ProbeState | null>(null);
  const [jobStats, setJobStats] = useState<JobQueueStatsResp | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const canReadJobs = hasPermission("job:read");

  const fetchDashboardData = useCallback(async () => {
    const [hRes, rRes, jRes] = await Promise.allSettled([
      api.healthz(),
      api.readyz(),
      canReadJobs ? api.getJobStats() : Promise.resolve(null),
    ]);
    return { hRes, rRes, jRes };
  }, [canReadJobs]);

  const applyDashboardData = useCallback(
    ({
      hRes,
      rRes,
      jRes,
    }: Awaited<ReturnType<typeof fetchDashboardData>>) => {
      setProbe({
        healthzOk: hRes.status === "fulfilled",
        readyzOk: rRes.status === "fulfilled",
        readyzMessage:
          rRes.status === "fulfilled" ? rRes.value : formatError(rRes.reason),
      });

      if (canReadJobs) {
        if (jRes.status === "fulfilled" && jRes.value) {
          setJobStats(jRes.value);
        } else if (jRes.status === "rejected") {
          toast.error(formatError(jRes.reason));
        }
      }
    },
    [canReadJobs],
  );

  const handleRefresh = async () => {
    if (!user || !hasAnyAdminAccess) return;
    setRefreshing(true);
    try {
      applyDashboardData(await fetchDashboardData());
    } finally {
      setRefreshing(false);
    }
  };

  useEffect(() => {
    if (!user || !hasAnyAdminAccess) return;
    let cancelled = false;
    void fetchDashboardData().then((data) => {
      if (!cancelled) {
        applyDashboardData(data);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [user, hasAnyAdminAccess, fetchDashboardData, applyDashboardData]);

  const copySnippet = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      toast.success("已复制到剪贴板");
      window.setTimeout(() => {
        setCopiedKey((prev) => (prev === key ? null : prev));
      }, 1800);
    } catch {
      toast.error("复制失败");
    }
  };

  if (!initialized) {
    return <Loading />;
  }

  if (!user) {
    return (
      <div className="mx-auto w-full max-w-xl p-6">
        <Card>
          <CardHeader>
            <CardTitle>欢迎使用 tibba 底座运维台</CardTitle>
            <CardDescription>
              用于管理用户与角色、应用凭证与 HMAC 密钥、后台任务队列与死信。请先登录或注册账号。
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-wrap gap-2">
            <Button asChild>
              <Link to="/login">登录</Link>
            </Button>
            <Button variant="outline" asChild>
              <Link to="/sign-up">注册账号</Link>
            </Button>
          </CardContent>
        </Card>
      </div>
    );
  }

  const roles = user.roles ?? [];
  const groups = user.groups ?? [];
  const permissions = user.permissions ?? [];

  if (!hasAnyAdminAccess) {
    const tomlSnippet = `[basic]\nsuper_admins = ["${user.account}"]`;
    const envSnippet = `TIBBA_WEB_BASIC_SUPER_ADMINS="${user.account}"`;
    return (
      <div className="flex flex-col gap-4">
        <Card>
          <CardHeader className="flex flex-row items-center justify-between gap-2">
            <div>
              <CardTitle className="flex items-center gap-2">
                <ShieldIcon className="size-5" />
                当前账户
              </CardTitle>
              <CardDescription>
                当前会话仅持有基础登录权限，尚未获授运维管理角色
              </CardDescription>
            </div>
            <Button variant="outline" size="sm" asChild>
              <Link to="/profile">
                <UserIcon />
                个人设置
              </Link>
            </Button>
          </CardHeader>
          <CardContent className="grid gap-4 sm:grid-cols-3">
            <div className="rounded-lg border p-3">
              <div className="text-xs text-muted-foreground">账号</div>
              <div className="mt-1 font-medium">{user.account}</div>
            </div>
            <div className="rounded-lg border p-3">
              <div className="text-xs text-muted-foreground">角色</div>
              <div className="mt-1 flex flex-wrap gap-1">
                {roles.length > 0 ? (
                  roles.map((r) => (
                    <Badge key={r} variant="secondary">
                      {r}
                    </Badge>
                  ))
                ) : (
                  <span className="text-sm text-muted-foreground">-</span>
                )}
              </div>
            </div>
            <div className="rounded-lg border p-3">
              <div className="text-xs text-muted-foreground">权限数</div>
              <div className="mt-1 text-xl font-semibold">
                {permissions.length}
              </div>
            </div>
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <ShieldAlertIcon className="size-5 text-amber-500" />
              等待授权 / 首个超管冷启动引导
            </CardTitle>
            <CardDescription>
              系统不会自动把首个注册用户设为超级管理员。若账号已在{" "}
              <code className="font-mono text-xs">basic.super_admins</code>{" "}
              中预配置，注册时会自动授予；若是注册后才补充配置，请按下方任一方式配置后重启服务并重新登录即可获授{" "}
              <code className="font-mono text-xs">su</code>{" "}
              超管，否则请联系现有超管为您分配{" "}
              <code className="font-mono text-xs">admin</code> 角色。
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            <div className="space-y-2">
              <div className="flex items-center justify-between text-xs text-muted-foreground">
                <span>方式一：开发环境配置（configs/dev.toml）</span>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => copySnippet("toml", tomlSnippet)}
                >
                  {copiedKey === "toml" ? <CheckIcon /> : <CopyIcon />}
                  复制
                </Button>
              </div>
              <pre className="overflow-x-auto rounded-md border bg-muted p-3 font-mono text-xs">
                {tomlSnippet}
              </pre>
            </div>
            <div className="space-y-2">
              <div className="flex items-center justify-between text-xs text-muted-foreground">
                <span>方式二：环境变量注入</span>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => copySnippet("env", envSnippet)}
                >
                  {copiedKey === "env" ? <CheckIcon /> : <CopyIcon />}
                  复制
                </Button>
              </div>
              <pre className="overflow-x-auto rounded-md border bg-muted p-3 font-mono text-xs">
                {envSnippet}
              </pre>
            </div>
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={async () => {
                  await refreshUser();
                  toast.info("已刷新当前会话信息（角色变更后需重新登录生效）");
                }}
              >
                <RefreshCwIcon />
                重新检查权限
              </Button>
              <Button size="sm" asChild>
                <Link to="/login">重新登录</Link>
              </Button>
            </div>
          </CardContent>
        </Card>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-4">
      <Card>
        <CardHeader className="flex flex-row items-center justify-between gap-2">
          <div>
            <CardTitle className="flex items-center gap-2">
              <ShieldIcon className="size-5" />
              当前账户
            </CardTitle>
            <CardDescription>
              通过 Cookie + Double-Submit CSRF 与服务端交互
            </CardDescription>
          </div>
          <div className="flex flex-wrap gap-2">
            {hasPermission("user:read") && (
              <Button variant="outline" size="sm" asChild>
                <Link to="/users">
                  <UsersIcon />
                  用户管理
                </Link>
              </Button>
            )}
            {hasPermission("app:read") && (
              <Button variant="outline" size="sm" asChild>
                <Link to="/apps">
                  <KeyRoundIcon />
                  应用凭证
                </Link>
              </Button>
            )}
            <Button variant="outline" size="sm" asChild>
              <Link to="/profile">
                <UserIcon />
                个人设置
              </Link>
            </Button>
          </div>
        </CardHeader>
        <CardContent className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
          <div className="rounded-lg border p-3">
            <div className="text-xs text-muted-foreground">账号</div>
            <div className="mt-1 font-medium">{user.account}</div>
          </div>
          <div className="rounded-lg border p-3">
            <div className="text-xs text-muted-foreground">角色</div>
            <div className="mt-1 flex flex-wrap gap-1">
              {roles.length > 0 ? (
                roles.map((r) => (
                  <Badge key={r} variant="secondary">
                    {r}
                  </Badge>
                ))
              ) : (
                <span className="text-sm text-muted-foreground">-</span>
              )}
            </div>
          </div>
          <div className="rounded-lg border p-3">
            <div className="text-xs text-muted-foreground">用户组</div>
            <div className="mt-1 flex flex-wrap gap-1">
              {groups.length > 0 ? (
                groups.map((g) => (
                  <Badge key={g} variant="outline">
                    {g}
                  </Badge>
                ))
              ) : (
                <span className="text-sm text-muted-foreground">-</span>
              )}
            </div>
          </div>
          <div className="rounded-lg border p-3">
            <div className="text-xs text-muted-foreground">权限码数</div>
            <div className="mt-1 text-xl font-semibold">
              {permissions.length}
            </div>
          </div>
        </CardContent>
      </Card>

      <Card>
        <CardHeader className="flex flex-row items-center justify-between gap-2">
          <CardTitle className="flex items-center gap-2">
            <ServerIcon className="size-5" />
            服务健康探针
          </CardTitle>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={refreshing}
            onClick={() => void handleRefresh()}
          >
            <RefreshCwIcon className={refreshing ? "animate-spin" : ""} />
            刷新
          </Button>
        </CardHeader>
        <CardContent>
          {!probe ? (
            <Loading />
          ) : (
            <div className="grid gap-4 sm:grid-cols-2">
              <div className="flex items-center justify-between rounded-lg border p-4">
                <div>
                  <div className="text-xs text-muted-foreground">
                    存活探针（GET /api/healthz）
                  </div>
                  <div className="mt-1 font-medium">进程状态</div>
                </div>
                <Badge variant={probe.healthzOk ? "default" : "destructive"}>
                  {probe.healthzOk ? "正常" : "异常"}
                </Badge>
              </div>
              <div className="flex items-center justify-between rounded-lg border p-4">
                <div>
                  <div className="text-xs text-muted-foreground">
                    就绪探针（GET /api/readyz）
                  </div>
                  <div className="mt-1 font-medium">PostgreSQL · Redis</div>
                </div>
                <Badge variant={probe.readyzOk ? "default" : "destructive"}>
                  {probe.readyzOk ? "就绪" : probe.readyzMessage}
                </Badge>
              </div>
            </div>
          )}
        </CardContent>
      </Card>

      {canReadJobs && (
        <Card>
          <CardHeader className="flex flex-row items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-2">
              <ActivityIcon className="size-5" />
              任务队列概览
            </CardTitle>
            <Button variant="outline" size="sm" asChild>
              <Link to="/jobs">管理死信队列</Link>
            </Button>
          </CardHeader>
          <CardContent>
            {!jobStats ? (
              <Loading />
            ) : (
              <div className="grid gap-4 sm:grid-cols-3">
                <div className="rounded-lg border p-4">
                  <div className="text-xs text-muted-foreground">待执行</div>
                  <div className="mt-1 text-2xl font-semibold">
                    {jobStats.pending}
                  </div>
                </div>
                <div className="rounded-lg border p-4">
                  <div className="text-xs text-muted-foreground">执行中</div>
                  <div className="mt-1 text-2xl font-semibold">
                    {jobStats.running}
                  </div>
                </div>
                <div className="rounded-lg border p-4">
                  <div className="text-xs text-muted-foreground">死信</div>
                  <div className="mt-1 text-2xl font-semibold text-destructive">
                    {jobStats.dead}
                  </div>
                </div>
              </div>
            )}
          </CardContent>
        </Card>
      )}
    </div>
  );
}
