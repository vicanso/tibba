import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  BanIcon,
  CheckCircle2Icon,
  LogOutIcon,
  PlusIcon,
  RefreshCwIcon,
  SearchIcon,
  ShieldCheckIcon,
  UsersIcon,
  XIcon,
} from "lucide-react";
import { toast } from "sonner";
import { api, type AdminUserInfo } from "@/api/client";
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
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { useAuth } from "@/context/auth-context";
import { usePageBreadcrumb } from "@/context/breadcrumb-context";
import { formatDateTime, formatError } from "@/lib/format";

const PAGE_LIMIT = 20;
const CUSTOM_ROLE_RE = /^[A-Za-z0-9_-]{1,64}$/;

type ConfirmAction =
  | { kind: "disable"; user: AdminUserInfo }
  | { kind: "revoke"; user: AdminUserInfo };

export default function Users() {
  usePageBreadcrumb([{ title: "用户管理" }]);
  const { user: currentUser, initialized, hasPermission } = useAuth();

  const canRead = hasPermission("user:read");
  const canWrite = hasPermission("user:write");
  const canEditRoles = hasPermission("user:role");

  const [users, setUsers] = useState<AdminUserInfo[]>([]);
  const [count, setCount] = useState(0);
  const [page, setPage] = useState(1);
  const [keywordInput, setKeywordInput] = useState("");
  const [keyword, setKeyword] = useState("");
  const [statusFilter, setStatusFilter] = useState<string>("all");
  const [loading, setLoading] = useState(false);

  const [confirmAction, setConfirmAction] = useState<ConfirmAction | null>(
    null,
  );
  const [roleDialogUser, setRoleDialogUser] = useState<AdminUserInfo | null>(
    null,
  );
  const [draftRoles, setDraftRoles] = useState<string[]>([]);
  const [customRoleInput, setCustomRoleInput] = useState("");
  const [busyId, setBusyId] = useState<number | null>(null);

  const fetchUsersPage = useCallback(
    () =>
      api.listUsers({
        page,
        limit: PAGE_LIMIT,
        order_by: "-id",
        keyword: keyword || undefined,
        status: statusFilter === "all" ? undefined : Number(statusFilter),
      }),
    [page, keyword, statusFilter],
  );

  const loadUsers = useCallback(async () => {
    if (!canRead) return;
    setLoading(true);
    try {
      const resp = await fetchUsersPage();
      setUsers(resp.users);
      setCount(resp.count);
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setLoading(false);
    }
  }, [canRead, fetchUsersPage]);

  useEffect(() => {
    if (!canRead) return;
    let cancelled = false;
    void fetchUsersPage()
      .then((resp) => {
        if (!cancelled) {
          setUsers(resp.users);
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
  }, [canRead, fetchUsersPage]);

  if (!initialized) {
    return <Loading />;
  }

  if (!currentUser || !canRead) {
    return (
      <Card>
        <CardHeader>
          <CardTitle>无权访问用户管理</CardTitle>
          <CardDescription>
            当前会话缺少 <code className="font-mono text-xs">user:read</code>{" "}
            权限码
          </CardDescription>
        </CardHeader>
      </Card>
    );
  }

  const totalPages = Math.max(1, Math.ceil(count / PAGE_LIMIT));

  const handleSearch = (e: FormEvent) => {
    e.preventDefault();
    setPage(1);
    setKeyword(keywordInput.trim());
  };

  const handleEnableUser = async (target: AdminUserInfo) => {
    setBusyId(target.id);
    try {
      await api.updateUserStatus(target.id, { status: 1 });
      toast.success(`已启用 ${target.account}`);
      await loadUsers();
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setBusyId(null);
    }
  };

  const handleConfirmAction = async () => {
    if (!confirmAction) return;
    const { kind, user: target } = confirmAction;
    setConfirmAction(null);
    setBusyId(target.id);
    try {
      if (kind === "disable") {
        await api.updateUserStatus(target.id, { status: 0 });
        toast.success(`已禁用 ${target.account} 并撤销全部会话`);
        await loadUsers();
      } else {
        await api.revokeUserSessions(target.id);
        toast.success(`已撤销 ${target.account} 的全部会话`);
      }
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setBusyId(null);
    }
  };

  const openRoleDialog = (target: AdminUserInfo) => {
    setRoleDialogUser(target);
    setDraftRoles([...target.roles]);
    setCustomRoleInput("");
  };

  const toggleAdminRole = (checked: boolean) => {
    setDraftRoles((prev) => {
      const rest = prev.filter((r) => r !== "admin");
      return checked ? ["admin", ...rest] : rest;
    });
  };

  const addCustomRole = () => {
    const val = customRoleInput.trim();
    if (!val) return;
    if (val === "su") {
      toast.error("su 超管只能通过 basic.super_admins 配置授予");
      return;
    }
    if (!CUSTOM_ROLE_RE.test(val)) {
      toast.error("角色名仅允许字母、数字、下划线和连字符（1~64 位）");
      return;
    }
    setDraftRoles((prev) => (prev.includes(val) ? prev : [...prev, val]));
    setCustomRoleInput("");
  };

  const saveRoles = async () => {
    if (!roleDialogUser) return;
    const target = roleDialogUser;
    setBusyId(target.id);
    try {
      await api.updateUserRoles(target.id, { roles: draftRoles });
      toast.success(`已更新 ${target.account} 的角色并撤销旧会话`);
      setRoleDialogUser(null);
      await loadUsers();
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <Card>
        <CardHeader className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <CardTitle className="flex items-center gap-2">
              <UsersIcon className="size-5" />
              用户管理
            </CardTitle>
            <CardDescription>
              支持按账号/昵称/邮箱搜索、启停账号、撤销会话；角色分配仅{" "}
              <code className="font-mono text-xs">su</code> 可操作，且不可修改自身或{" "}
              <code className="font-mono text-xs">su</code> 账号
            </CardDescription>
          </div>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={loading}
            onClick={() => void loadUsers()}
          >
            <RefreshCwIcon className={loading ? "animate-spin" : ""} />
            刷新
          </Button>
        </CardHeader>
        <CardContent className="space-y-4">
          <form
            onSubmit={handleSearch}
            className="flex flex-wrap items-center gap-2"
          >
            <Input
              className="w-64"
              placeholder="搜索账号 / 昵称 / 邮箱"
              value={keywordInput}
              onChange={(e) => setKeywordInput(e.target.value)}
            />
            <Select
              value={statusFilter}
              onValueChange={(val) => {
                setPage(1);
                setStatusFilter(val);
              }}
            >
              <SelectTrigger className="w-32">
                <SelectValue placeholder="状态" />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">全部状态</SelectItem>
                <SelectItem value="1">已启用</SelectItem>
                <SelectItem value="0">已禁用</SelectItem>
              </SelectContent>
            </Select>
            <Button type="submit" variant="secondary" size="sm">
              <SearchIcon />
              查询
            </Button>
          </form>

          <div className="rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="w-16">ID</TableHead>
                  <TableHead>账号 / 昵称</TableHead>
                  <TableHead>联系方式</TableHead>
                  <TableHead>角色</TableHead>
                  <TableHead>状态</TableHead>
                  <TableHead>最后登录</TableHead>
                  <TableHead>创建时间</TableHead>
                  <TableHead className="text-right">操作</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {loading && users.length === 0 ? (
                  <TableRow>
                    <TableCell colSpan={8}>
                      <Loading />
                    </TableCell>
                  </TableRow>
                ) : users.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={8}
                      className="py-8 text-center text-muted-foreground"
                    >
                      暂无匹配用户
                    </TableCell>
                  </TableRow>
                ) : (
                  users.map((item) => {
                    const isSelf = item.account === currentUser.account;
                    const isSu = item.roles.includes("su");
                    const protectedTarget = isSelf || isSu;
                    const rowBusy = busyId === item.id;

                    return (
                      <TableRow key={item.id}>
                        <TableCell className="font-mono text-xs">
                          #{item.id}
                        </TableCell>
                        <TableCell>
                          <div className="flex items-center gap-1.5 font-medium">
                            <span>{item.account}</span>
                            {isSelf && <Badge variant="outline">当前</Badge>}
                          </div>
                          {item.nickname && (
                            <div className="text-xs text-muted-foreground">
                              {item.nickname}
                            </div>
                          )}
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          <div>{item.email || "-"}</div>
                          {item.phone && <div>{item.phone}</div>}
                        </TableCell>
                        <TableCell>
                          <div className="flex flex-wrap gap-1">
                            {item.roles.length > 0 ? (
                              item.roles.map((r) => (
                                <Badge
                                  key={r}
                                  variant={
                                    r === "su"
                                      ? "default"
                                      : r === "admin"
                                        ? "secondary"
                                        : "outline"
                                  }
                                >
                                  {r}
                                </Badge>
                              ))
                            ) : (
                              <span className="text-xs text-muted-foreground">
                                -
                              </span>
                            )}
                          </div>
                        </TableCell>
                        <TableCell>
                          <Badge
                            variant={
                              item.status === 1 ? "default" : "destructive"
                            }
                          >
                            {item.status === 1 ? "启用" : "禁用"}
                          </Badge>
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {formatDateTime(item.last_login_at)}
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {formatDateTime(item.created)}
                        </TableCell>
                        <TableCell className="text-right">
                          <div className="flex flex-wrap justify-end gap-1.5">
                            {canEditRoles && (
                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                disabled={protectedTarget || rowBusy}
                                onClick={() => openRoleDialog(item)}
                              >
                                <ShieldCheckIcon />
                                角色
                              </Button>
                            )}
                            {canWrite && (
                              <>
                                {item.status === 1 ? (
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    disabled={protectedTarget || rowBusy}
                                    onClick={() =>
                                      setConfirmAction({
                                        kind: "disable",
                                        user: item,
                                      })
                                    }
                                  >
                                    <BanIcon />
                                    禁用
                                  </Button>
                                ) : (
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    disabled={protectedTarget || rowBusy}
                                    onClick={() => void handleEnableUser(item)}
                                  >
                                    <CheckCircle2Icon />
                                    启用
                                  </Button>
                                )}
                                <Button
                                  type="button"
                                  variant="outline"
                                  size="sm"
                                  disabled={protectedTarget || rowBusy}
                                  onClick={() =>
                                    setConfirmAction({
                                      kind: "revoke",
                                      user: item,
                                    })
                                  }
                                >
                                  <LogOutIcon />
                                  踢下线
                                </Button>
                              </>
                            )}
                          </div>
                        </TableCell>
                      </TableRow>
                    );
                  })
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

      <Dialog
        open={Boolean(roleDialogUser)}
        onOpenChange={(open) => {
          if (!open) setRoleDialogUser(null);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              分配角色：{roleDialogUser?.account ?? ""}
            </DialogTitle>
            <DialogDescription>
              保存后会立即撤销该用户此前签发的全部登录会话；
              <code className="font-mono text-xs">su</code>{" "}
              超管仅支持配置引导，不能通过接口授予。
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-4">
            <div className="flex items-center justify-between rounded-md border p-3">
              <div>
                <div className="text-sm font-medium">admin 管理员角色</div>
                <div className="text-xs text-muted-foreground">
                  拥有应用凭证、用户启停与任务死信管理权限
                </div>
              </div>
              <Switch
                checked={draftRoles.includes("admin")}
                onCheckedChange={toggleAdminRole}
              />
            </div>

            <div className="space-y-2">
              <Label htmlFor="custom-role-input">添加自定义角色</Label>
              <div className="flex gap-2">
                <Input
                  id="custom-role-input"
                  placeholder="例如 ops_viewer"
                  value={customRoleInput}
                  onChange={(e) => setCustomRoleInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      addCustomRole();
                    }
                  }}
                />
                <Button type="button" variant="secondary" onClick={addCustomRole}>
                  <PlusIcon />
                  添加
                </Button>
              </div>
            </div>

            <div className="flex min-h-10 flex-wrap items-center gap-1.5 rounded-md border p-2.5">
              {draftRoles.length > 0 ? (
                draftRoles.map((role) => (
                  <Badge key={role} variant="secondary" className="gap-1">
                    <span>{role}</span>
                    <button
                      type="button"
                      aria-label={`移除 ${role}`}
                      className="rounded-full hover:bg-foreground/10"
                      onClick={() =>
                        setDraftRoles((prev) => prev.filter((r) => r !== role))
                      }
                    >
                      <XIcon className="size-3" />
                    </button>
                  </Badge>
                ))
              ) : (
                <span className="text-xs text-muted-foreground">
                  无额外角色（普通登录用户）
                </span>
              )}
            </div>
          </div>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => setRoleDialogUser(null)}
            >
              取消
            </Button>
            <Button
              type="button"
              disabled={busyId === roleDialogUser?.id}
              onClick={() => void saveRoles()}
            >
              保存角色
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <AlertDialog
        open={Boolean(confirmAction)}
        onOpenChange={(open) => {
          if (!open) setConfirmAction(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {confirmAction?.kind === "disable"
                ? `确认禁用账号 ${confirmAction.user.account}？`
                : `确认撤销 ${confirmAction?.user.account ?? ""} 的全部会话？`}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {confirmAction?.kind === "disable"
                ? "禁用后该用户全部已有 Cookie 与 Bearer 会话将立即失效，且无法重新登录，直到再次启用。"
                : "该用户此前签发的所有 Cookie 与 Bearer 令牌将立即失效，需重新登录。"}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>取消</AlertDialogCancel>
            <AlertDialogAction onClick={() => void handleConfirmAction()}>
              确认执行
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
