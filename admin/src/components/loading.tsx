import { Loader2Icon } from "lucide-react";

export function Loading({ label = "加载中..." }: { label?: string }) {
  return (
    <div className="flex min-h-[180px] items-center justify-center gap-2 text-sm text-muted-foreground">
      <Loader2Icon className="size-4 animate-spin" />
      <span>{label}</span>
    </div>
  );
}
