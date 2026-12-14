import { useCallback, useEffect, useState } from "react";
import {
  ActivityIcon,
  EyeIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  TrashIcon,
} from "lucide-react";
import { toast } from "sonner";
import { api, type DeadJobInfo, type JobQueueStatsResp } from "@/api/client";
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
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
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

export default function Jobs() {
  usePageBreadcrumb([{ title: "任务与死信" }]);
  const { user, initialized, hasPermission } = useAuth();

  const canRead = hasPermission("job:read");
  const canWrite = hasPermission("job:write");

  const [stats, setStats] = useState<JobQueueStatsResp | null>(null);
  const [deadJobs, setDeadJobs] = useState<DeadJobInfo[]>([]);
  const [count, setCount] = useState(0);
  const [page, setPage] = useState(1);
  const [loading, setLoading] = useState(false);

  const [payloadJob, setPayloadJob] = useState<DeadJobInfo | null>(null);
  const [purgeJob, setPurgeJob] = useState<DeadJobInfo | null>(null);
  const [retryingId, setRetryingId] = useState<number | null>(null);

  const fetchJobsPage = useCallback(
    () =>
      Promise.all([
        api.getJobStats(),
        api.listDeadJobs({ page, limit: PAGE_LIMIT }),
      ]),
    [page],
  );

  const loadJobs = useCallback(async () => {
    if (!canRead) return;
    setLoading(true);
    try {
      const [statsRes, deadRes] = await fetchJobsPage();
      setStats(statsRes);
      setDeadJobs(deadRes.jobs);
      setCount(deadRes.count);
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setLoading(false);
    }
  }, [canRead, fetchJobsPage]);

  useEffect(() => {
    if (!canRead) return;
    let cancelled = false;
    void fetchJobsPage()
      .then(([statsRes, deadRes]) => {
        if (!cancelled) {
          setStats(statsRes);
          setDeadJobs(deadRes.jobs);
          setCount(deadRes.count);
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
  }, [canRead, fetchJobsPage]);

  if (!initialized) {
    return <Loading />;
  }

  if (!user || !canRead) {
    return (
      <Card>
        <CardHeader>
          <CardTitle>无权访问任务与死信</CardTitle>
          <CardDescription>
            当前会话缺少 <code className="font-mono text-xs">job:read</code>{" "}
            权限码
          </CardDescription>
        </CardHeader>
      </Card>
    );
  }

  const totalPages = Math.max(1, Math.ceil(count / PAGE_LIMIT));

  const handleRetry = async (id: number) => {
    setRetryingId(id);
    try {
      await api.retryDeadJob(id);
      toast.success(`死信任务 #${id} 已重新入队`);
      await loadJobs();
    } catch (err) {
      toast.error(formatError(err));
    } finally {
      setRetryingId(null);
    }
  };

  const handlePurgeConfirm = async () => {
    if (!purgeJob) return;
    const target = purgeJob;
    setPurgeJob(null);
    try {
      await api.purgeDeadJob(target.id);
      toast.success(`已清除死信任务 #${target.id}`);
      await loadJobs();
    } catch (err) {
      toast.error(formatError(err));
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2 text-lg font-semibold">
          <ActivityIcon className="size-5" />
          <span>异步任务队列</span>
        </div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={loading}
          onClick={() => void loadJobs()}
        >
          <RefreshCwIcon className={loading ? "animate-spin" : ""} />
          刷新
        </Button>
      </div>

      <div className="grid gap-4 sm:grid-cols-3">
        <Card>
          <CardHeader className="pb-2">
            <CardDescription>待执行（Pending）</CardDescription>
            <CardTitle className="text-3xl">{stats?.pending ?? "-"}</CardTitle>
          </CardHeader>
        </Card>
        <Card>
          <CardHeader className="pb-2">
            <CardDescription>执行中（Running）</CardDescription>
            <CardTitle className="text-3xl">{stats?.running ?? "-"}</CardTitle>
          </CardHeader>
        </Card>
        <Card>
          <CardHeader className="pb-2">
            <CardDescription>死信（Dead）</CardDescription>
            <CardTitle className="text-3xl text-destructive">
              {stats?.dead ?? "-"}
            </CardTitle>
          </CardHeader>
        </Card>
      </div>

      <Card>
        <CardHeader>
          <CardTitle>死信队列（Dead Letters）</CardTitle>
          <CardDescription>
            重试次数耗尽后隔离保留的任务，可排查入参与错误详情后一键重放或清除
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          <div className="rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="w-16">ID</TableHead>
                  <TableHead>队列</TableHead>
                  <TableHead>任务类型</TableHead>
                  <TableHead>尝试次数</TableHead>
                  <TableHead>最近错误</TableHead>
                  <TableHead>计划时间</TableHead>
                  <TableHead>入队时间</TableHead>
                  <TableHead className="text-right">操作</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {loading && deadJobs.length === 0 ? (
                  <TableRow>
                    <TableCell colSpan={8}>
                      <Loading />
                    </TableCell>
                  </TableRow>
                ) : deadJobs.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={8}
                      className="py-8 text-center text-muted-foreground"
                    >
                      当前没有死信任务
                    </TableCell>
                  </TableRow>
                ) : (
                  deadJobs.map((job) => (
                    <TableRow key={job.id}>
                      <TableCell className="font-mono text-xs">
                        #{job.id}
                      </TableCell>
                      <TableCell>
                        <Badge variant="outline">{job.queue}</Badge>
                      </TableCell>
                      <TableCell className="font-mono text-xs">
                        {job.job_type}
                      </TableCell>
                      <TableCell className="text-xs">
                        {job.attempts} / {job.max_attempts}
                      </TableCell>
                      <TableCell className="max-w-64 truncate text-xs text-destructive">
                        {job.last_error || "-"}
                      </TableCell>
                      <TableCell className="text-xs text-muted-foreground">
                        {formatDateTime(job.run_at)}
                      </TableCell>
                      <TableCell className="text-xs text-muted-foreground">
                        {formatDateTime(job.created)}
                      </TableCell>
                      <TableCell className="text-right">
                        <div className="flex flex-wrap justify-end gap-1.5">
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            onClick={() => setPayloadJob(job)}
                          >
                            <EyeIcon />
                            详情
                          </Button>
                          {canWrite && (
                            <>
                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                disabled={retryingId === job.id}
                                onClick={() => void handleRetry(job.id)}
                              >
                                <RotateCcwIcon />
                                重放
                              </Button>
                              <Button
                                type="button"
                                variant="destructive"
                                size="sm"
                                onClick={() => setPurgeJob(job)}
                              >
                                <TrashIcon />
                                清除
                              </Button>
                            </>
                          )}
                        </div>
                      </TableCell>
                    </TableRow>
                  ))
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
        open={Boolean(payloadJob)}
        onOpenChange={(open) => {
          if (!open) setPayloadJob(null);
        }}
      >
        <DialogContent className="max-w-2xl">
          <DialogHeader>
            <DialogTitle>
              任务详情 {payloadJob ? `#${payloadJob.id} (${payloadJob.job_type})` : ""}
            </DialogTitle>
          </DialogHeader>
          {payloadJob && (
            <div className="space-y-3">
              {payloadJob.last_error && (
                <div className="space-y-1">
                  <div className="text-xs text-muted-foreground">最近错误</div>
                  <pre className="max-h-40 overflow-auto rounded-md border bg-muted p-3 font-mono text-xs text-destructive whitespace-pre-wrap break-all">
                    {payloadJob.last_error}
                  </pre>
                </div>
              )}
              <div className="space-y-1">
                <div className="text-xs text-muted-foreground">Payload</div>
                <pre className="max-h-[50vh] overflow-auto rounded-md border bg-muted p-4 font-mono text-xs whitespace-pre-wrap break-all">
                  {JSON.stringify(payloadJob.payload, null, 2)}
                </pre>
              </div>
            </div>
          )}
        </DialogContent>
      </Dialog>

      <AlertDialog
        open={Boolean(purgeJob)}
        onOpenChange={(open) => {
          if (!open) setPurgeJob(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              确认永久清除死信 #{purgeJob?.id ?? ""}？
            </AlertDialogTitle>
            <AlertDialogDescription>
              清除后该死信记录将从数据库删除，无法恢复。
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>取消</AlertDialogCancel>
            <AlertDialogAction onClick={() => void handlePurgeConfirm()}>
              确认清除
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
