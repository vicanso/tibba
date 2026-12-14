import { useState } from "react";
import { Outlet } from "react-router";
import { AppHeader } from "@/components/app-header";
import { AppSidebar } from "@/components/app-sidebar";
import { SidebarInset, SidebarProvider } from "@/components/ui/sidebar";
import { BreadcrumbProvider } from "@/context/breadcrumb";

const SIDEBAR_STORAGE_KEY = "sidebarOpen";

export default function Root() {
  const [open, setOpen] = useState(() => {
    const saved = window.localStorage.getItem(SIDEBAR_STORAGE_KEY);
    return saved === null ? true : saved === "true";
  });

  return (
    <BreadcrumbProvider>
      <SidebarProvider
        open={open}
        onOpenChange={(next) => {
          window.localStorage.setItem(SIDEBAR_STORAGE_KEY, String(next));
          setOpen(next);
        }}
      >
        <AppSidebar />
        <SidebarInset className="min-w-0">
          <AppHeader />
          <main className="flex flex-1 flex-col gap-4 p-4">
            <Outlet />
          </main>
        </SidebarInset>
      </SidebarProvider>
    </BreadcrumbProvider>
  );
}
