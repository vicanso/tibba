import { useState, type FormEvent } from "react";
import { Link } from "react-router";
import { Loader2Icon, LockKeyholeIcon, UserIcon } from "lucide-react";
import { toast } from "sonner";
import { api, type UserMeResp } from "@/api/client";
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useAuth } from "@/context/auth-context";
import { usePageBreadcrumb } from "@/context/breadcrumb-context";
import { formatError } from "@/lib/format";
import { sha256Hex } from "@/lib/sha256";

function ProfileDetailsForm({
  user,
  onSaved,
}: {
  user: UserMeResp;
  onSaved: () => Promise<UserMeResp | null>;
}) {
  const [nickname, setNickname] = useState(user.nickname ?? "");
  const [phone, setPhone] = useState(user.phone ?? "");
  const [email, setEmail] = useState(user.email ?? "");
  const [avatar, setAvatar] = useState(user.avatar ?? "");
  const [savingProfile, setSavingProfile] = useState(false);

  const handleSaveProfile = async (e: FormEvent) => {
    e.preventDefault();
    setSavingProfile(true);
    try {
      await api.updateProfile({
        nickname: nickname.trim() || null,
        phone: phone.trim() || null,
        email: email.trim() || null,
        avatar: avatar.trim() || null,
      });
      await onSaved();
      toast.success("个人资料已更新");
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setSavingProfile(false);
    }
  };

  return (
    <form onSubmit={handleSaveProfile} className="grid gap-4 sm:grid-cols-2">
      <div className="space-y-2">
        <Label htmlFor="profile-nickname">昵称</Label>
        <Input
          id="profile-nickname"
          placeholder="显示名称"
          value={nickname}
          onChange={(e) => setNickname(e.target.value)}
        />
      </div>
      <div className="space-y-2">
        <Label htmlFor="profile-phone">手机号</Label>
        <Input
          id="profile-phone"
          placeholder="可选"
          value={phone}
          onChange={(e) => setPhone(e.target.value)}
        />
      </div>
      <div className="space-y-2">
        <Label htmlFor="profile-email">邮箱</Label>
        <Input
          id="profile-email"
          type="email"
          placeholder="name@example.com"
          value={email}
          onChange={(e) => setEmail(e.target.value)}
        />
      </div>
      <div className="space-y-2">
        <Label htmlFor="profile-avatar">头像 URL</Label>
        <Input
          id="profile-avatar"
          type="url"
          placeholder="https://..."
          value={avatar}
          onChange={(e) => setAvatar(e.target.value)}
        />
      </div>
      <div className="sm:col-span-2">
        <Button type="submit" disabled={savingProfile}>
          {savingProfile && <Loader2Icon className="animate-spin" />}
          保存资料
        </Button>
      </div>
    </form>
  );
}

export default function Profile() {
  usePageBreadcrumb([{ title: "个人设置" }]);
  const { user, initialized, refreshUser } = useAuth();

  const [oldPassword, setOldPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [savingPassword, setSavingPassword] = useState(false);

  if (!initialized) {
    return <Loading />;
  }

  if (!user) {
    return (
      <Card className="mx-auto w-full max-w-md">
        <CardHeader>
          <CardTitle>请先登录</CardTitle>
          <CardDescription>登录后可查看和修改个人资料与密码</CardDescription>
        </CardHeader>
        <CardContent>
          <Button asChild>
            <Link to="/login">前往登录</Link>
          </Button>
        </CardContent>
      </Card>
    );
  }

  const roles = user.roles ?? [];
  const groups = user.groups ?? [];
  const permissions = user.permissions ?? [];

  const handleSavePassword = async (e: FormEvent) => {
    e.preventDefault();
    if (user.has_password && !oldPassword) {
      toast.error("请输入旧密码");
      return;
    }
    if (newPassword.length < 6) {
      toast.error("新密码长度至少 6 位");
      return;
    }
    if (newPassword !== confirmPassword) {
      toast.error("两次输入的新密码不一致");
      return;
    }

    setSavingPassword(true);
    try {
      const [oldHash, newHash] = await Promise.all([
        user.has_password ? sha256Hex(oldPassword) : Promise.resolve(undefined),
        sha256Hex(newPassword),
      ]);
      await api.changePassword({
        old_password: oldHash ?? null,
        new_password: newHash,
      });
      await refreshUser();
      setOldPassword("");
      setNewPassword("");
      setConfirmPassword("");
      toast.success("密码已更新，其他历史会话已全部吊销");
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setSavingPassword(false);
    }
  };

  const profileFormKey = [
    user.account,
    user.nickname ?? "",
    user.phone ?? "",
    user.email ?? "",
    user.avatar ?? "",
  ].join("|");

  return (
    <div className="flex flex-col gap-4">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2">
            <UserIcon className="size-5" />
            个人资料
          </CardTitle>
          <CardDescription>
            查看当前账号角色/权限码，或更新昵称与联系方式
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-6">
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            <div className="space-y-1.5">
              <div className="text-xs text-muted-foreground">账号</div>
              <div className="rounded-md border px-3 py-1.5 text-sm font-medium">
                {user.account}
              </div>
            </div>
            <div className="space-y-1.5">
              <div className="text-xs text-muted-foreground">角色</div>
              <div className="flex min-h-9 flex-wrap items-center gap-1.5 rounded-md border px-3 py-1.5">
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
            <div className="space-y-1.5">
              <div className="text-xs text-muted-foreground">用户组</div>
              <div className="flex min-h-9 flex-wrap items-center gap-1.5 rounded-md border px-3 py-1.5">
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
            <div className="space-y-1.5 sm:col-span-2 lg:col-span-3">
              <div className="text-xs text-muted-foreground">生效权限码</div>
              <div className="flex min-h-9 flex-wrap items-center gap-1.5 rounded-md border px-3 py-1.5">
                {permissions.length > 0 ? (
                  permissions.map((perm) => (
                    <Badge
                      key={perm}
                      variant="outline"
                      className="font-mono text-xs"
                    >
                      {perm}
                    </Badge>
                  ))
                ) : (
                  <span className="text-sm text-muted-foreground">-</span>
                )}
              </div>
            </div>
          </div>

          <ProfileDetailsForm
            key={profileFormKey}
            user={user}
            onSaved={refreshUser}
          />
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2">
            <LockKeyholeIcon className="size-5" />
            修改密码
          </CardTitle>
          <CardDescription>
            修改成功后会自动吊销除当前外的所有其他设备会话
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form
            onSubmit={handleSavePassword}
            className="grid max-w-md gap-4"
          >
            {user.has_password && (
              <div className="space-y-2">
                <Label htmlFor="pwd-old">旧密码</Label>
                <Input
                  id="pwd-old"
                  type="password"
                  autoComplete="current-password"
                  value={oldPassword}
                  onChange={(e) => setOldPassword(e.target.value)}
                />
              </div>
            )}
            <div className="space-y-2">
              <Label htmlFor="pwd-new">新密码</Label>
              <Input
                id="pwd-new"
                type="password"
                autoComplete="new-password"
                placeholder="至少 6 位"
                value={newPassword}
                onChange={(e) => setNewPassword(e.target.value)}
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor="pwd-confirm">确认新密码</Label>
              <Input
                id="pwd-confirm"
                type="password"
                autoComplete="new-password"
                value={confirmPassword}
                onChange={(e) => setConfirmPassword(e.target.value)}
              />
            </div>
            <div>
              <Button type="submit" disabled={savingPassword}>
                {savingPassword && <Loader2Icon className="animate-spin" />}
                更新密码
              </Button>
            </div>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}
