import path from "path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

function manualChunks(id: string) {
  if (id.includes("node_modules")) {
    if (
      id.includes("/react/") ||
      id.includes("/react-dom/") ||
      id.includes("/react-router/")
    ) {
      return "react-vendor";
    }
    return "vendor";
  }
  if (id.includes("components/ui")) {
    return "ui";
  }
}

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": path.resolve(import.meta.dirname, "./src"),
    },
  },
  base: "/admin/",
  build: {
    chunkSizeWarningLimit: 1024 * 1024,
    rollupOptions: {
      output: {
        manualChunks,
      },
    },
  },
  server: {
    host: "0.0.0.0",
    proxy: {
      "/api": {
        target: "http://127.0.0.1:5000",
      },
    },
  },
});
