import { useCallback, useMemo, useState } from "react";
import {
  BreadcrumbContext,
  type BreadcrumbItem,
} from "@/context/breadcrumb-context";

export function BreadcrumbProvider({
  children,
}: {
  children: React.ReactNode;
}) {
  const [items, setItemsState] = useState<BreadcrumbItem[]>([]);

  const setItems = useCallback((next: BreadcrumbItem[]) => {
    setItemsState((prev) => {
      if (
        prev.length === next.length &&
        prev.every(
          (item, idx) =>
            item.title === next[idx]?.title && item.url === next[idx]?.url,
        )
      ) {
        return prev;
      }
      return next;
    });
  }, []);

  const value = useMemo(() => ({ items, setItems }), [items, setItems]);

  return (
    <BreadcrumbContext.Provider value={value}>
      {children}
    </BreadcrumbContext.Provider>
  );
}
