import React from "react";
import { ThemeProvider } from "next-themes";
import { RouterProvider } from "react-router";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";
import { AuthProvider } from "@/context/auth";
import router from "@/routers";

export default function App() {
  return (
    <React.StrictMode>
      <ThemeProvider
        storageKey="ui-theme"
        attribute="class"
        defaultTheme="system"
        enableSystem
      >
        <TooltipProvider>
          <AuthProvider>
            <Toaster richColors />
            <RouterProvider router={router} />
          </AuthProvider>
        </TooltipProvider>
      </ThemeProvider>
    </React.StrictMode>
  );
}
