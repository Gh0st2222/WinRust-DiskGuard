// Lab only. Default observes request shape. Optional hint build changes eligible creates.
#include <fltKernel.h>
typedef struct _STATS
{
    volatile LONG64 writes, bytes, candidates, adjacent, flushes, bypass, missed, fast, groups;
} STATS;
typedef struct _TRACK
{
    KSPIN_LOCK lock;
    LONGLONG end;
    LONG epoch;
    ULONG used;
} TRACK;
static STATS stats;
#ifndef DG_HINT_EXPERIMENT
static volatile LONG epoch;
#endif
static PFLT_FILTER filter;
static PFLT_PORT server;
static PFLT_PORT client;

static NTSTATUS attach(PCFLT_RELATED_OBJECTS o, FLT_INSTANCE_SETUP_FLAGS flags, DEVICE_TYPE device,
                       FLT_FILESYSTEM_TYPE fs)
{
    UNREFERENCED_PARAMETER(o);
    return (flags & FLTFL_INSTANCE_SETUP_MANUAL_ATTACHMENT) && device == FILE_DEVICE_DISK_FILE_SYSTEM &&
                   fs == FLT_FSTYPE_NTFS
               ? STATUS_SUCCESS
               : STATUS_FLT_DO_NOT_ATTACH;
}
static NTSTATUS detach(PCFLT_RELATED_OBJECTS o, FLT_INSTANCE_QUERY_TEARDOWN_FLAGS flags)
{
    UNREFERENCED_PARAMETER(o);
    UNREFERENCED_PARAMETER(flags);
    return STATUS_SUCCESS;
}
#ifdef DG_HINT_EXPERIMENT
// Guest-only experiment. Never strip flags or handle a write ourselves.
static FLT_PREOP_CALLBACK_STATUS hint(PFLT_CALLBACK_DATA d, PCFLT_RELATED_OBJECTS o, PVOID *ctx)
{
    UNREFERENCED_PARAMETER(o);
    UNREFERENCED_PARAMETER(ctx);
    PFLT_IO_PARAMETER_BLOCK b = d->Iopb;
    ULONG options = b->Parameters.Create.Options;
    InterlockedIncrement64(&stats.writes);
    if (d->RequestorMode == UserMode && (options >> 24) == FILE_CREATE &&
        b->Parameters.Create.ShareAccess == 0 && b->Parameters.Create.SecurityContext &&
        (options & (FILE_SYNCHRONOUS_IO_NONALERT | FILE_SYNCHRONOUS_IO_ALERT)) &&
        !(options & (FILE_NO_INTERMEDIATE_BUFFERING | FILE_WRITE_THROUGH | FILE_SEQUENTIAL_ONLY |
                     FILE_RANDOM_ACCESS | FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT |
                     FILE_DELETE_ON_CLOSE | FILE_OPEN_BY_FILE_ID | FILE_OPEN_FOR_BACKUP_INTENT)))
    {
        ACCESS_MASK access = b->Parameters.Create.SecurityContext->DesiredAccess;
        if ((access & FILE_WRITE_DATA) && !(access & (FILE_READ_DATA | FILE_EXECUTE)))
        {
            b->Parameters.Create.Options |= FILE_SEQUENTIAL_ONLY;
            FltSetCallbackDataDirty(d);
            InterlockedIncrement64(&stats.candidates);
        }
    }
    return FLT_PREOP_SUCCESS_NO_CALLBACK;
}
#else
static FLT_POSTOP_CALLBACK_STATUS opened(PFLT_CALLBACK_DATA d, PCFLT_RELATED_OBJECTS o, PVOID ctx,
                                         FLT_POST_OPERATION_FLAGS flags)
{
    TRACK *p;
    UNREFERENCED_PARAMETER(ctx);
    if ((flags & FLTFL_POST_OPERATION_DRAINING) || !NT_SUCCESS(d->IoStatus.Status) ||
        d->IoStatus.Status == STATUS_REPARSE || !o->FileObject->WriteAccess ||
        (o->FileObject->Flags & (FO_NO_INTERMEDIATE_BUFFERING | FO_WRITE_THROUGH)) ||
        !FltSupportsStreamHandleContexts(o->FileObject))
        return FLT_POSTOP_FINISHED_PROCESSING;
    if (NT_SUCCESS(FltAllocateContext(filter, FLT_STREAMHANDLE_CONTEXT, sizeof(TRACK), NonPagedPoolNx,
                                      (PFLT_CONTEXT *)&p)))
    {
        KeInitializeSpinLock(&p->lock);
        p->end = -1;
        p->used = 0;
        p->epoch = epoch;
        (void)FltSetStreamHandleContext(o->Instance, o->FileObject, FLT_SET_CONTEXT_KEEP_IF_EXISTS, p, NULL);
        FltReleaseContext(p);
    }
    return FLT_POSTOP_FINISHED_PROCESSING;
}
static FLT_PREOP_CALLBACK_STATUS observe(PFLT_CALLBACK_DATA d, PCFLT_RELATED_OBJECTS o, PVOID *ctx)
{
    TRACK *p;
    PFLT_IO_PARAMETER_BLOCK b = d->Iopb;
    UNREFERENCED_PARAMETER(ctx);
    if (b->MajorFunction == IRP_MJ_FLUSH_BUFFERS)
    {
        InterlockedIncrement64(&stats.flushes);
        InterlockedIncrement(&epoch);
        return FLT_PREOP_SUCCESS_NO_CALLBACK;
    }
    ULONG size = b->Parameters.Write.Length;
    LONGLONG offset = b->Parameters.Write.ByteOffset.QuadPart;
    InterlockedIncrement64(&stats.writes);
    InterlockedAdd64(&stats.bytes, size);
    if (FLT_IS_FASTIO_OPERATION(d))
        InterlockedIncrement64(&stats.fast);
    if (!size || size > 65536 || offset < 0 || offset > MAXLONGLONG - size ||
        (b->IrpFlags & (IRP_PAGING_IO | IRP_NOCACHE)) || (o->FileObject->Flags & FO_WRITE_THROUGH) ||
        (b->OperationFlags & SL_WRITE_THROUGH) || (!FLT_IS_IRP_OPERATION(d) && !FLT_IS_FASTIO_OPERATION(d)))
    {
        InterlockedIncrement64(&stats.bypass);
        if (!(b->IrpFlags & IRP_PAGING_IO))
            InterlockedIncrement(&epoch);
    }
    else if (NT_SUCCESS(FltGetStreamHandleContext(o->Instance, o->FileObject, (PFLT_CONTEXT *)&p)))
    {
        KIRQL irql;
        KeAcquireSpinLock(&p->lock, &irql);
        LONG current = epoch;
        BOOLEAN adjacent = (p->end == offset && p->epoch == current);
        BOOLEAN start = !adjacent || p->used > 262144 - size;
        p->used = start ? size : p->used + size;
        p->epoch = current;
        p->end = offset + size;
        KeReleaseSpinLock(&p->lock, irql);
        InterlockedIncrement64(&stats.candidates);
        if (adjacent)
            InterlockedIncrement64(&stats.adjacent);
        if (start)
            InterlockedIncrement64(&stats.groups);
        FltReleaseContext(p);
    }
    else
        InterlockedIncrement64(&stats.missed);
    return FLT_PREOP_SUCCESS_NO_CALLBACK;
}
#endif
static NTSTATUS connect(PFLT_PORT port, PVOID a, PVOID b, ULONG n, PVOID *cookie)
{
    UNREFERENCED_PARAMETER(a);
    UNREFERENCED_PARAMETER(b);
    UNREFERENCED_PARAMETER(n);
    *cookie = NULL;
    client = port;
    return STATUS_SUCCESS;
}
static VOID disconnect(PVOID cookie)
{
    UNREFERENCED_PARAMETER(cookie);
    FltCloseClientPort(filter, &client);
}
static NTSTATUS query(PVOID cookie, PVOID in, ULONG len, PVOID out, ULONG cap, PULONG used)
{
    UNREFERENCED_PARAMETER(cookie);
    UNREFERENCED_PARAMETER(in);
    UNREFERENCED_PARAMETER(len);
    *used = 0;
    if (!out || cap < sizeof(stats))
        return STATUS_BUFFER_TOO_SMALL;
    __try
    {
        RtlCopyMemory(out, &stats, sizeof(stats));
    }
    __except (EXCEPTION_EXECUTE_HANDLER)
    {
        return GetExceptionCode();
    }
    *used = sizeof(stats);
    return STATUS_SUCCESS;
}
static NTSTATUS unload(FLT_FILTER_UNLOAD_FLAGS flags)
{
    UNREFERENCED_PARAMETER(flags);
    FltCloseCommunicationPort(server);
    FltUnregisterFilter(filter);
    return STATUS_SUCCESS;
}
#ifdef DG_HINT_EXPERIMENT
static const FLT_CONTEXT_REGISTRATION contexts[] = {{FLT_CONTEXT_END}};
static const FLT_OPERATION_REGISTRATION callbacks[] = {{IRP_MJ_CREATE, 0, hint, NULL},
                                                       {IRP_MJ_OPERATION_END}};
#else
static const FLT_CONTEXT_REGISTRATION contexts[] = {
    {FLT_STREAMHANDLE_CONTEXT, 0, NULL, sizeof(TRACK), 'hGDD'}, {FLT_CONTEXT_END}};
static const FLT_OPERATION_REGISTRATION callbacks[] = {
    {IRP_MJ_CREATE, 0, NULL, opened},
    {IRP_MJ_WRITE,
     FLTFL_OPERATION_REGISTRATION_SKIP_PAGING_IO | FLTFL_OPERATION_REGISTRATION_SKIP_NON_CACHED_NON_PAGING_IO,
     observe, NULL},
    {IRP_MJ_FLUSH_BUFFERS, 0, observe, NULL},
    {IRP_MJ_OPERATION_END}};
#endif
static const FLT_REGISTRATION registration = {
    sizeof(FLT_REGISTRATION), FLT_REGISTRATION_VERSION, 0, contexts, callbacks, unload, attach, detach};
DRIVER_INITIALIZE DriverEntry;
NTSTATUS DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry)
{
    NTSTATUS status;
    PSECURITY_DESCRIPTOR sd = NULL;
    UNICODE_STRING name = RTL_CONSTANT_STRING(L"\\DgLabStats");
    OBJECT_ATTRIBUTES attr;
    UNREFERENCED_PARAMETER(registry);
    if (!NT_SUCCESS(RtlCheckRegistryKey(RTL_REGISTRY_CONTROL, L"MiniNT")))
        return STATUS_NOT_SUPPORTED;
    status = FltRegisterFilter(driver, &registration, &filter);
    if (!NT_SUCCESS(status))
        return status;
    status = FltBuildDefaultSecurityDescriptor(&sd, FLT_PORT_ALL_ACCESS);
    if (NT_SUCCESS(status))
    {
        InitializeObjectAttributes(&attr, &name, OBJ_KERNEL_HANDLE | OBJ_CASE_INSENSITIVE, NULL, sd);
        status = FltCreateCommunicationPort(filter, &server, &attr, NULL, connect, disconnect, query, 1);
        FltFreeSecurityDescriptor(sd);
    }
    if (NT_SUCCESS(status))
    {
        status = FltStartFiltering(filter);
        if (!NT_SUCCESS(status))
            FltCloseCommunicationPort(server);
    }
    if (!NT_SUCCESS(status))
        FltUnregisterFilter(filter);
    return status;
}
