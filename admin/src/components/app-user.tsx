import { useState } from "react";
import { Link, useNavigate } from "react-router";
import {
  CheckIcon,
  Loader2Icon,
  LogInIcon,
  LogOutIcon,
  MoonIcon,
  MoreVerticalIcon,
  SunIcon,
  SunMoonIcon,
  UserCircleIcon,
} from "lucide-react";
import { useTheme } from "next-themes";
import { toast } from "sonner";
import { Avatar, AvatarFallback, AvatarImage } from "@/components/ui/avatar";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  useSidebar,
} from "@/components/ui/sidebar";
import { useAuth } from "@/context/auth-context";
import { formatError } from "@/lib/format";

export function AppUser() {
  const [processing, setProcessing] = useState(false);
  const { setTheme, theme } = useTheme();
  const { open, isMobile } = useSidebar();
  const { user, initialized, logout } = useAuth();
  const navigate = useNavigate();

  const handleLogout = async () => {
    if (processing) return;
    setProcessing(true);
    try {
      await logout();
      toast.success("已退出登录");
      navigate("/login");
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setProcessing(false);
    }
  };

  if (!initialized) {
    return (
      <SidebarMenu>
        <SidebarMenuItem>
          <div className="flex items-center justify-center py-2 text-xs text-muted-foreground">
            <Loader2Icon className="size-4 animate-spin" />
            {open && <span className="ml-2">加载中...</span>}
          </div>
        </SidebarMenuItem>
      </SidebarMenu>
    );
  }

  if (!user) {
    return (
      <SidebarMenu>
        <SidebarMenuItem>
          <Button
            asChild
            variant={open ? "outline" : "ghost"}
            size={open ? "default" : "icon"}
            className="w-full"
          >
            <Link to="/login">
              <LogInIcon className="size-4" />
              {open && <span>登录</span>}
            </Link>
          </Button>
        </SidebarMenuItem>
      </SidebarMenu>
    );
  }

  const displayName = user.nickname || user.account;
  const displaySub =
    user.email ||
    (user.roles && user.roles.length > 0 ? user.roles.join(", ") : "普通用户");

  const renderUser = (avatarClass?: string) => (
    <>
      <Avatar className={`h-8 w-8 rounded-lg ${avatarClass ?? ""}`}>
        <AvatarImage src={user.avatar ?? undefined} alt={displayName} />
        <AvatarFallback className="rounded-lg">
          {displayName.slice(0, 2).toUpperCase()}
        </AvatarFallback>
      </Avatar>
      <div className="grid flex-1 text-left text-sm leading-tight">
        <span className="truncate font-medium">
          {processing ? (
            <Loader2Icon className="size-4 animate-spin" />
          ) : (
            displayName
          )}
        </span>
        <span className="truncate text-xs text-muted-foreground">
          {displaySub}
        </span>
      </div>
    </>
  );

  return (
    <SidebarMenu>
      <SidebarMenuItem>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <SidebarMenuButton
              size="lg"
              className="data-[state=open]:bg-sidebar-accent data-[state=open]:text-sidebar-accent-foreground"
            >
              {renderUser("grayscale")}
              <MoreVerticalIcon className="ml-auto size-4" />
            </SidebarMenuButton>
          </DropdownMenuTrigger>
          <DropdownMenuContent
            className="w-[--radix-dropdown-menu-trigger-width] min-w-56 rounded-lg"
            side={isMobile ? "bottom" : "right"}
            align="end"
            sideOffset={4}
          >
            <DropdownMenuLabel className="p-0 font-normal">
              <div className="flex items-center gap-2 px-1 py-1.5 text-left text-sm">
                {renderUser()}
              </div>
            </DropdownMenuLabel>
            <DropdownMenuSeparator />
            <DropdownMenuGroup>
              <DropdownMenuItem asChild>
                <Link to="/profile">
                  <UserCircleIcon />
                  个人设置
                </Link>
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem onClick={() => setTheme("system")}>
                {theme === "system" ? <CheckIcon /> : <SunMoonIcon />}
                <span>跟随系统</span>
              </DropdownMenuItem>
              <DropdownMenuItem onClick={() => setTheme("light")}>
                {theme === "light" ? <CheckIcon /> : <SunIcon />}
                <span>浅色模式</span>
              </DropdownMenuItem>
              <DropdownMenuItem onClick={() => setTheme("dark")}>
                {theme === "dark" ? <CheckIcon /> : <MoonIcon />}
                <span>深色模式</span>
              </DropdownMenuItem>
            </DropdownMenuGroup>
            <DropdownMenuSeparator />
            <DropdownMenuItem onClick={handleLogout}>
              <LogOutIcon />
              退出登录
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </SidebarMenuItem>
    </SidebarMenu>
  );
}
