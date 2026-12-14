import type { ComponentType } from "react";
import { Link, useLocation } from "react-router";
import {
  ActivityIcon,
  HomeIcon,
  KeyRoundIcon,
  ServerIcon,
  UserIcon,
  UsersIcon,
} from "lucide-react";
import { AppUser } from "@/components/app-user";
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarRail,
} from "@/components/ui/sidebar";
import { useAuth } from "@/context/auth-context";

interface NavItem {
  title: string;
  url: string;
  icon: ComponentType<{ className?: string }>;
  permission?: string;
}

interface NavGroup {
  title: string;
  items: NavItem[];
}

export function AppSidebar(props: React.ComponentProps<typeof Sidebar>) {
  const location = useLocation();
  const { user, hasPermission } = useAuth();

  const groups: NavGroup[] = [
    {
      title: "概览",
      items: [{ title: "总览", url: "/", icon: HomeIcon }],
    },
  ];

  const opsItems: NavItem[] = [
    {
      title: "用户管理",
      url: "/users",
      icon: UsersIcon,
      permission: "user:read",
    },
    {
      title: "应用凭证",
      url: "/apps",
      icon: KeyRoundIcon,
      permission: "app:read",
    },
    {
      title: "任务与死信",
      url: "/jobs",
      icon: ActivityIcon,
      permission: "job:read",
    },
  ].filter((item) => !item.permission || hasPermission(item.permission));

  if (opsItems.length > 0) {
    groups.push({ title: "运维管控", items: opsItems });
  }

  if (user) {
    groups.push({
      title: "账户",
      items: [{ title: "个人设置", url: "/profile", icon: UserIcon }],
    });
  }

  const isActive = (url: string) => {
    if (url === "/") {
      return location.pathname === "/";
    }
    return (
      location.pathname === url || location.pathname.startsWith(`${url}/`)
    );
  };

  return (
    <Sidebar collapsible="icon" {...props}>
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton size="lg" asChild>
              <Link to="/">
                <div className="flex aspect-square size-8 items-center justify-center rounded-lg bg-sidebar-primary text-sidebar-primary-foreground">
                  <ServerIcon className="size-4" />
                </div>
                <div className="grid flex-1 text-left text-sm leading-tight">
                  <span className="truncate font-semibold">tibba</span>
                  <span className="truncate text-xs text-muted-foreground">
                    底座运维台
                  </span>
                </div>
              </Link>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        {groups.map((group) => (
          <SidebarGroup key={group.title}>
            <SidebarGroupLabel>{group.title}</SidebarGroupLabel>
            <SidebarGroupContent>
              <SidebarMenu>
                {group.items.map((item) => (
                  <SidebarMenuItem key={item.url} title={item.title}>
                    <SidebarMenuButton asChild isActive={isActive(item.url)}>
                      <Link to={item.url}>
                        <item.icon />
                        <span>{item.title}</span>
                      </Link>
                    </SidebarMenuButton>
                  </SidebarMenuItem>
                ))}
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        ))}
      </SidebarContent>
      <SidebarRail />
      <SidebarFooter>
        <AppUser />
      </SidebarFooter>
    </Sidebar>
  );
}
