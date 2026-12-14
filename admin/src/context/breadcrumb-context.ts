import { createContext, useContext, useEffect } from "react";

export interface BreadcrumbItem {
  title: string;
  url?: string;
}

export interface BreadcrumbContextValue {
  items: BreadcrumbItem[];
  setItems: (items: BreadcrumbItem[]) => void;
}

export const BreadcrumbContext = createContext<BreadcrumbContextValue | null>(
  null,
);

export function useBreadcrumb(): BreadcrumbContextValue {
  const ctx = useContext(BreadcrumbContext);
  if (!ctx) {
    throw new Error("useBreadcrumb must be used inside BreadcrumbProvider");
  }
  return ctx;
}

export function usePageBreadcrumb(items: BreadcrumbItem[]) {
  const { setItems } = useBreadcrumb();
  const serialized = JSON.stringify(items);

  useEffect(() => {
    setItems(JSON.parse(serialized) as BreadcrumbItem[]);
    return () => {
      setItems([]);
    };
  }, [serialized, setItems]);
}
