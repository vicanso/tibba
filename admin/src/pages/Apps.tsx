import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  CheckIcon,
  CopyIcon,
  KeyRoundIcon,
  PencilIcon,
  PlusIcon,
  RefreshCwIcon,
  RotateCwIcon,
  SearchIcon,
  TrashIcon,
  XIcon,
} from "lucide-react";
import { toast } from "sonner";
import { api, type AppInfo } from "@/api/client";
import { Loading } from "@/components/loading";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { Textarea } from "@/components/ui/textarea";
import { useAuth } from "@/context/auth-context";
import { usePageBreadcrumb } from "@/context/breadcrumb-context";
import { formatDateTime, formatError } from "@/lib/format";

const PAGE_LIMIT = 20;
const PRESET_PERMISSIONS = ["note:read", "note:write", "note:*"];
const APP_PERM_RE = /^[a-z0-9][a-z0-9_-]*(:([a-z0-9][a-z0-9_-]*|\*))+$/;

interface AppDraft {
  name: string;
  permissions: string[];
  allowedIpsText: string;
  status: number;
  remark: string;
}

interface SecretReveal {
  appId: string;
  appSecret: string;
  permissions: string[];
}

function emptyDraft(): AppDraft {
  return {
    name: "",
    permissions: ["note:read"],
    allowedIpsText: "127.0.0.1/32",
    status: 1,
    remark: "",
  };
}

function parseIps(raw: string): string[] {
  return raw
    .split(/[\n,;]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

function buildCurlExample(
  appId: string,
  appSecret: string,
  permissions: string[],
): string {
  const origin =
    typeof window !== "undefined"
      ? window.location.origin
      : "http://127.0.0.1:5000";
  const path = permissions.some((p) => p.startsWith("note:"))
    ? "/api/notes"
    : "/api/notes";
  return [
    `APP_ID="${appId}"`,
    `APP_SECRET="${appSecret}"`,
    `APP_TS=$(date +%s)`,
    `METHOD="GET"`,
    `REQ_PATH="${path}"`,
    `APP_SIGN=$(printf '%s\\n%s\\n%s\\n%s' "$APP_ID" "$APP_TS" "$METHOD" "$REQ_PATH" | openssl dgst -sha256 -hmac "$APP_SECRET" | awk '{print $NF}')`,
    `curl "${origin}\${REQ_PATH}?app_id=\${APP_ID}&app_ts=\${APP_TS}&app_sign=\${APP_SIGN}"`,
  ].join("\n");
}

export default function Apps() {
  usePageBreadcrumb([{ title: "应用凭证" }]);
  const { user, initialized, hasPermission } = useAuth();

  const canRead = hasPermission("app:read");
  const canWrite = hasPermission("app:write");

  const [apps, setApps] = useState<AppInfo[]>([]);
  const [count, setCount] = useState(0);
  const [page, setPage] = useState(1);
  const [keywordInput, setKeywordInput] = useState("");
  const [keyword, setKeyword] = useState("");
  const [loading, setLoading] = useState(false);

  const [editorOpen, setEditorOpen] = useState(false);
  const [editingApp, setEditingApp] = useState<AppInfo | null>(null);
  const [draft, setDraft] = useState<AppDraft>(emptyDraft);
  const [permInput, setPermInput] = useState("");
  const [saving, setSaving] = useState(false);

  const [secretReveal, setSecretReveal] = useState<SecretReveal | null>(null);
  const [rotateTarget, setRotateTarget] = useState<AppInfo | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<AppInfo | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const fetchAppsPage = useCallback(
    () =>
      api.listApps({
        page,
        limit: PAGE_LIMIT,
        order_by: "-id",
        keyword: keyword || undefined,
      }),
    [page, keyword],
  );

  const loadApps = useCallback(async () => {
    if (!canRead) return;
    setLoading(true);
    try {
      const resp = await fetchAppsPage();
      setApps(resp.apps);
      setCount(resp.count);
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setLoading(false);
    }
  }, [canRead, fetchAppsPage]);

  useEffect(() => {
    if (!canRead) return;
    let cancelled = false;
    void fetchAppsPage()
      .then((resp) => {
        if (!cancelled) {
          setApps(resp.apps);
          setCount(resp.count);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          toast.error(formatError(err));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [canRead, fetchAppsPage]);

  if (!initialized) {
    return <Loading />;
  }

  if (!user || !canRead) {
    return (
      <Card>
        <CardHeader>
          <CardTitle>无权访问应用凭证</CardTitle>
          <CardDescription>
            当前会话缺少 <code className="font-mono text-xs">app:read</code>{" "}
            权限码
          </CardDescription>
        </CardHeader>
      </Card>
    );
  }

  const totalPages = Math.max(1, Math.ceil(count / PAGE_LIMIT));

  const copyText = async (key: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedId(key);
      toast.success("已复制到剪贴板");
      window.setTimeout(() => {
        setCopiedId((prev) => (prev === key ? null : prev));
      }, 1800);
    } catch {
      toast.error("复制失败");
    }
  };

  const openCreate = () => {
    setEditingApp(null);
    setDraft(emptyDraft());
    setPermInput("");
    setEditorOpen(true);
  };

  const openEdit = (item: AppInfo) => {
    setEditingApp(item);
    setDraft({
      name: item.name,
      permissions: [...item.permissions],
      allowedIpsText: item.allowed_ips.join("\n"),
      status: item.status,
      remark: item.remark,
    });
    setPermInput("");
    setEditorOpen(true);
  };

  const togglePresetPermission = (perm: string) => {
    setDraft((prev) => ({
      ...prev,
      permissions: prev.permissions.includes(perm)
        ? prev.permissions.filter((p) => p !== perm)
        : [...prev.permissions, perm],
    }));
  };

  const addCustomPermission = () => {
    const val = permInput.trim();
    if (!val) return;
    if (val === "*" || val === "app" || val.startsWith("app:")) {
      toast.error("应用凭证不允许绑定 * 或 app:* 管理权限");
      return;
    }
    if (!APP_PERM_RE.test(val)) {
      toast.error("权限码格式须为 resource:action（如 note:read 或 note:*）");
      return;
    }
    setDraft((prev) => ({
      ...prev,
      permissions: prev.permissions.includes(val)
        ? prev.permissions
        : [...prev.permissions, val],
    }));
    setPermInput("");
  };

  const handleSave = async (e: FormEvent) => {
    e.preventDefault();
    const name = draft.name.trim();
    const allowedIps = parseIps(draft.allowedIpsText);
    if (!name) {
      toast.error("请输入应用名称");
      return;
    }
    if (draft.permissions.length === 0) {
      toast.error("请至少配置一个权限码");
      return;
    }
    if (allowedIps.length === 0) {
      toast.error("来源 IP / CIDR 白名单不能为空");
      return;
    }

    setSaving(true);
    try {
      if (editingApp) {
        await api.updateApp(editingApp.app_id, {
          name,
          permissions: draft.permissions,
          allowed_ips: allowedIps,
          status: draft.status,
          remark: draft.remark,
        });
        toast.success(`已更新应用 ${name}`);
        setEditorOpen(false);
        await loadApps();
      } else {
        const created = await api.createApp({
          name,
          permissions: draft.permissions,
          allowed_ips: allowedIps,
          remark: draft.remark,
        });
        toast.success(`已创建应用 ${created.name}`);
        setEditorOpen(false);
        setSecretReveal({
          appId: created.app_id,
          appSecret: created.app_secret,
          permissions: created.permissions,
        });
        await loadApps();
      }
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleRotateConfirm = async () => {
    if (!rotateTarget) return;
    const target = rotateTarget;
    setRotateTarget(null);
    try {
      const resp = await api.rotateAppSecret(target.app_id);
      toast.success(`已轮换 ${target.app_id} 密钥`);
      setSecretReveal({
        appId: resp.app_id,
        appSecret: resp.app_secret,
        permissions: target.permissions,
      });
    } catch (err) {
      toast.error(formatError(err));
    }
  };

  const handleDeleteConfirm = async () => {
    if (!deleteTarget) return;
    const target = deleteTarget;
    setDeleteTarget(null);
    try {
      await api.deleteApp(target.app_id);
      toast.success(`已删除应用 ${target.app_id}`);
      await loadApps();
    } catch (err) {
      toast.error(formatError(err));
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <Card>
        <CardHeader className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <CardTitle className="flex items-center gap-2">
              <KeyRoundIcon className="size-5" />
              应用凭证
            </CardTitle>
            <CardDescription>
              供内部系统通过 query 参数 HMAC 签名调用，需强制配置来源 IP/CIDR
              白名单；密钥仅在创建或轮换时返回一次明文
            </CardDescription>
          </div>
          <div className="flex flex-wrap gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={loading}
              onClick={() => void loadApps()}
            >
              <RefreshCwIcon className={loading ? "animate-spin" : ""} />
              刷新
            </Button>
            {canWrite && (
              <Button type="button" size="sm" onClick={openCreate}>
                <PlusIcon />
                新建应用
              </Button>
            )}
          </div>
        </CardHeader>
        <CardContent className="space-y-4">
          <form
            onSubmit={(e) => {
              e.preventDefault();
              setPage(1);
              setKeyword(keywordInput.trim());
            }}
            className="flex flex-wrap items-center gap-2"
          >
            <Input
              className="w-64"
              placeholder="搜索应用名称 / app_id"
              value={keywordInput}
              onChange={(e) => setKeywordInput(e.target.value)}
            />
            <Button type="submit" variant="secondary" size="sm">
              <SearchIcon />
              查询
            </Button>
          </form>

          <div className="rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>名称 / 备注</TableHead>
                  <TableHead>app_id</TableHead>
                  <TableHead>权限码</TableHead>
                  <TableHead>IP 白名单</TableHead>
                  <TableHead>状态</TableHead>
                  <TableHead>最近使用</TableHead>
                  <TableHead>创建时间</TableHead>
                  <TableHead className="text-right">操作</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {loading && apps.length === 0 ? (
                  <TableRow>
                    <TableCell colSpan={8}>
                      <Loading />
                    </TableCell>
                  </TableRow>
                ) : apps.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={8}
                      className="py-8 text-center text-muted-foreground"
                    >
                      暂无应用凭证
                    </TableCell>
                  </TableRow>
                ) : (
                  apps.map((item) => (
                    <TableRow key={item.app_id}>
                      <TableCell>
                        <div className="font-medium">{item.name}</div>
                        {item.remark && (
                          <div className="max-w-48 truncate text-xs text-muted-foreground">
                            {item.remark}
                          </div>
                        )}
                      </TableCell>
                      <TableCell>
                        <div className="flex items-center gap-1 font-mono text-xs">
                          <span>{item.app_id}</span>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon-xs"
                            aria-label={`复制 ${item.app_id}`}
                            onClick={() => void copyText(item.app_id, item.app_id)}
                          >
                            {copiedId === item.app_id ? (
                              <CheckIcon />
                            ) : (
                              <CopyIcon />
                            )}
                          </Button>
                        </div>
                      </TableCell>
                      <TableCell>
                        <div className="flex max-w-48 flex-wrap gap-1">
                          {item.permissions.map((perm) => (
                            <Badge
                              key={perm}
                              variant="outline"
                              className="font-mono text-xs"
                            >
                              {perm}
                            </Badge>
                          ))}
                        </div>
                      </TableCell>
                      <TableCell>
                        <div className="flex max-w-48 flex-wrap gap-1">
                          {item.allowed_ips.map((cidr) => (
                            <Badge
                              key={cidr}
                              variant="secondary"
                              className="font-mono text-xs"
                            >
                              {cidr}
                            </Badge>
                          ))}
                        </div>
                      </TableCell>
                      <TableCell>
                        <Badge
                          variant={item.status === 1 ? "default" : "destructive"}
                        >
                          {item.status === 1 ? "启用" : "禁用"}
                        </Badge>
                      </TableCell>
                      <TableCell className="text-xs text-muted-foreground">
                        {formatDateTime(item.last_used_at)}
                      </TableCell>
                      <TableCell className="text-xs text-muted-foreground">
                        {formatDateTime(item.created)}
                      </TableCell>
                      <TableCell className="text-right">
                        {canWrite && (
                          <div className="flex flex-wrap justify-end gap-1.5">
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              onClick={() => openEdit(item)}
                            >
                              <PencilIcon />
                              编辑
                            </Button>
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              onClick={() => setRotateTarget(item)}
                            >
                              <RotateCwIcon />
                              轮换密钥
                            </Button>
                            <Button
                              type="button"
                              variant="destructive"
                              size="sm"
                              onClick={() => setDeleteTarget(item)}
                            >
                              <TrashIcon />
                              删除
                            </Button>
                          </div>
                        )}
                      </TableCell>
                    </TableRow>
                  ))
                )}
              </TableBody>
            </Table>
          </div>

          <div className="flex items-center justify-between text-xs text-muted-foreground">
            <span>
              第 {page} / {totalPages} 页 · 共 {count} 条
            </span>
            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={page <= 1 || loading}
                onClick={() => setPage((p) => Math.max(1, p - 1))}
              >
                上一页
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={page >= totalPages || loading}
                onClick={() => setPage((p) => p + 1)}
              >
                下一页
              </Button>
            </div>
          </div>
        </CardContent>
      </Card>

      <Dialog open={editorOpen} onOpenChange={setEditorOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>
              {editingApp ? `编辑应用：${editingApp.app_id}` : "新建应用凭证"}
            </DialogTitle>
            <DialogDescription>
              权限码不可包含 <code className="font-mono text-xs">*</code> 或{" "}
              <code className="font-mono text-xs">app:*</code>
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleSave} className="space-y-4">
            <div className="space-y-2">
              <Label htmlFor="app-name">应用名称</Label>
              <Input
                id="app-name"
                placeholder="例如 billing-worker"
                value={draft.name}
                onChange={(e) =>
                  setDraft((prev) => ({ ...prev, name: e.target.value }))
                }
              />
            </div>

            <div className="space-y-2">
              <Label>权限码</Label>
              <div className="flex flex-wrap gap-1.5">
                {PRESET_PERMISSIONS.map((perm) => {
                  const selected = draft.permissions.includes(perm);
                  return (
                    <Button
                      key={perm}
                      type="button"
                      size="sm"
                      variant={selected ? "default" : "outline"}
                      className="font-mono text-xs"
                      onClick={() => togglePresetPermission(perm)}
                    >
                      {perm}
                    </Button>
                  );
                })}
              </div>
              <div className="flex gap-2">
                <Input
                  placeholder="自定义权限码，如 report:read"
                  value={permInput}
                  onChange={(e) => setPermInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      addCustomPermission();
                    }
                  }}
                />
                <Button
                  type="button"
                  variant="secondary"
                  onClick={addCustomPermission}
                >
                  添加
                </Button>
              </div>
              <div className="flex min-h-9 flex-wrap gap-1.5 rounded-md border p-2">
                {draft.permissions.map((perm) => (
                  <Badge
                    key={perm}
                    variant="secondary"
                    className="gap-1 font-mono text-xs"
                  >
                    <span>{perm}</span>
                    <button
                      type="button"
                      aria-label={`移除 ${perm}`}
                      onClick={() =>
                        setDraft((prev) => ({
                          ...prev,
                          permissions: prev.permissions.filter(
                            (p) => p !== perm,
                          ),
                        }))
                      }
                    >
                      <XIcon className="size-3" />
                    </button>
                  </Badge>
                ))}
              </div>
            </div>

            <div className="space-y-2">
              <Label htmlFor="app-ips">来源 IP / CIDR 白名单（每行或逗号分隔）</Label>
              <Textarea
                id="app-ips"
                rows={3}
                className="font-mono text-xs"
                placeholder={"127.0.0.1/32\n10.0.0.0/8"}
                value={draft.allowedIpsText}
                onChange={(e) =>
                  setDraft((prev) => ({
                    ...prev,
                    allowedIpsText: e.target.value,
                  }))
                }
              />
            </div>

            {editingApp && (
              <div className="flex items-center justify-between rounded-md border p-3">
                <div>
                  <div className="text-sm font-medium">启用状态</div>
                  <div className="text-xs text-muted-foreground">
                    禁用后该应用的签名调用会立即被拒绝
                  </div>
                </div>
                <Switch
                  checked={draft.status === 1}
                  onCheckedChange={(checked) =>
                    setDraft((prev) => ({ ...prev, status: checked ? 1 : 0 }))
                  }
                />
              </div>
            )}

            <div className="space-y-2">
              <Label htmlFor="app-remark">备注</Label>
              <Input
                id="app-remark"
                placeholder="可选说明"
                value={draft.remark}
                onChange={(e) =>
                  setDraft((prev) => ({ ...prev, remark: e.target.value }))
                }
              />
            </div>

            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                onClick={() => setEditorOpen(false)}
              >
                取消
              </Button>
              <Button type="submit" disabled={saving}>
                保存
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <Dialog
        open={Boolean(secretReveal)}
        onOpenChange={(open) => {
          if (!open) setSecretReveal(null);
        }}
      >
        <DialogContent className="max-w-2xl">
          <DialogHeader>
            <DialogTitle>应用密钥（仅本次展示）</DialogTitle>
            <DialogDescription>
              请立即妥善保存 <code className="font-mono text-xs">app_secret</code>
              ；关闭后无法再次读取明文，只能通过轮换生成新密钥。
            </DialogDescription>
          </DialogHeader>
          {secretReveal && (
            <div className="space-y-4">
              <div className="space-y-1.5">
                <div className="text-xs text-muted-foreground">app_id</div>
                <div className="flex items-center justify-between rounded-md border bg-muted px-3 py-2 font-mono text-xs">
                  <span>{secretReveal.appId}</span>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    onClick={() =>
                      void copyText("reveal-id", secretReveal.appId)
                    }
                  >
                    {copiedId === "reveal-id" ? <CheckIcon /> : <CopyIcon />}
                  </Button>
                </div>
              </div>
              <div className="space-y-1.5">
                <div className="text-xs text-muted-foreground">app_secret</div>
                <div className="flex items-center justify-between rounded-md border bg-muted px-3 py-2 font-mono text-xs break-all">
                  <span>{secretReveal.appSecret}</span>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    onClick={() =>
                      void copyText("reveal-secret", secretReveal.appSecret)
                    }
                  >
                    {copiedId === "reveal-secret" ? (
                      <CheckIcon />
                    ) : (
                      <CopyIcon />
                    )}
                  </Button>
                </div>
              </div>
              <div className="space-y-1.5">
                <div className="flex items-center justify-between text-xs text-muted-foreground">
                  <span>签名调用示例（HMAC-SHA256）</span>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() =>
                      void copyText(
                        "reveal-curl",
                        buildCurlExample(
                          secretReveal.appId,
                          secretReveal.appSecret,
                          secretReveal.permissions,
                        ),
                      )
                    }
                  >
                    {copiedId === "reveal-curl" ? <CheckIcon /> : <CopyIcon />}
                    复制命令
                  </Button>
                </div>
                <pre className="overflow-x-auto rounded-md border bg-muted p-3 font-mono text-xs">
                  {buildCurlExample(
                    secretReveal.appId,
                    secretReveal.appSecret,
                    secretReveal.permissions,
                  )}
                </pre>
              </div>
            </div>
          )}
        </DialogContent>
      </Dialog>

      <AlertDialog
        open={Boolean(rotateTarget)}
        onOpenChange={(open) => {
          if (!open) setRotateTarget(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              确认轮换 {rotateTarget?.app_id ?? ""} 的密钥？
            </AlertDialogTitle>
            <AlertDialogDescription>
              轮换后旧密钥会立即失效，并清除服务端凭证缓存，调用方需同步更新配置。
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>取消</AlertDialogCancel>
            <AlertDialogAction onClick={() => void handleRotateConfirm()}>
              确认轮换
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog
        open={Boolean(deleteTarget)}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              确认删除应用 {deleteTarget?.name ?? ""}？
            </AlertDialogTitle>
            <AlertDialogDescription>
              删除后凭证将立即失效，依赖该凭证的内部调用将返回 401。
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>取消</AlertDialogCancel>
            <AlertDialogAction onClick={() => void handleDeleteConfirm()}>
              确认删除
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
