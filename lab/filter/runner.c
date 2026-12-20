#define UNICODE
#define _UNICODE
#include <windows.h>
#include <fltuser.h>
#include <stdio.h>
#include <stdint.h>
#include <stdarg.h>
#ifdef DG_HINT_EXPERIMENT
#define RESULT_FILE L"T:\\results4.txt"
#define ATTACH_SEQUENCE "1001011001101001"
#else
#define RESULT_FILE L"T:\\results3.txt"
#define ATTACH_SEQUENCE "0110100110010110"
#endif
static HANDLE port, serial, logfile;
static LARGE_INTEGER freq;
static void say(const char *fmt, ...)
{
    char buf[500];
    DWORD n;
    va_list ap;
    va_start(ap, fmt);
    vsprintf_s(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    puts(buf);
    fflush(stdout);
    strcat_s(buf, sizeof(buf), "\r\n");
    if (serial != INVALID_HANDLE_VALUE)
        WriteFile(serial, buf, (DWORD)strlen(buf), &n, NULL);
    if (logfile != INVALID_HANDLE_VALUE)
        WriteFile(logfile, buf, (DWORD)strlen(buf), &n, NULL);
}
static void check(BOOL ok, int line)
{
    if (!ok)
    {
        DWORD e = GetLastError();
        say("ERROR line %d code %lu", line, e);
        ExitProcess(2);
    }
}
#define OK(x) check(!!(x), __LINE__)
#define HR(x)                                                                                                \
    do                                                                                                       \
    {                                                                                                        \
        HRESULT hr = (x);                                                                                    \
        if (FAILED(hr))                                                                                      \
        {                                                                                                    \
            say("HRESULT %08lx line %d", hr, __LINE__);                                                      \
            ExitProcess(3);                                                                                  \
        }                                                                                                    \
    } while (0)
static void instance(HKEY root, const wchar_t *path)
{
    HKEY k, i;
    DWORD one = 1;
    OK(!RegCreateKeyEx(root, path, 0, NULL, 0, KEY_WRITE, NULL, &k, NULL));
    OK(!RegSetValueEx(k, L"DefaultInstance", 0, REG_SZ, (BYTE *)L"DgTrial", sizeof(L"DgTrial")));
    OK(!RegCreateKeyEx(k, L"DgTrial", 0, NULL, 0, KEY_WRITE, NULL, &i, NULL));
    OK(!RegSetValueEx(i, L"Altitude", 0, REG_SZ, (BYTE *)L"370891.71", sizeof(L"370891.71")));
    OK(!RegSetValueEx(i, L"Flags", 0, REG_DWORD, (BYTE *)&one, sizeof(one)));
    RegCloseKey(i);
    RegCloseKey(k);
}
static SC_HANDLE install(void)
{
    HKEY key;
    SC_HANDLE scm = OpenSCManager(NULL, NULL, SC_MANAGER_CREATE_SERVICE);
    OK(scm);
    SC_HANDLE svc = CreateService(scm, L"DgLab", L"DgLab", SERVICE_ALL_ACCESS, SERVICE_FILE_SYSTEM_DRIVER,
                                  SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL,
                                  L"\\SystemRoot\\System32\\drivers\\dglab.sys", L"FSFilter Activity Monitor",
                                  NULL, L"FltMgr\0", NULL, NULL);
    OK(svc);
    CloseServiceHandle(scm);
    OK(!RegOpenKeyEx(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Services\\DgLab", 0, KEY_WRITE, &key));
    instance(key, L"Instances");
    instance(key, L"Parameters\\Instances");
    RegCloseKey(key);
    OK(StartService(svc, 0, NULL));
    say("driver started");
    HR(FilterConnectCommunicationPort(L"\\DgLabStats", 0, NULL, 0, NULL, &port));
    return svc;
}
static void stats(void)
{
    DWORD n;
    BYTE query = 0;
    unsigned long long v[9] = {0};
    HR(FilterSendMessage(port, &query, 1, v, sizeof(v), &n));
    OK(n == sizeof(v));
    say("stats %llu %llu %llu %llu %llu %llu %llu %llu %llu", v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7],
        v[8]);
}
static DWORD WINAPI trial(LPVOID arg)
{
    unsigned id = (unsigned)(uintptr_t)arg, mode = id % 6;
    DWORD flags = mode == 1 ? FILE_FLAG_WRITE_THROUGH : mode == 2 ? FILE_FLAG_NO_BUFFERING : 0;
    WCHAR name[64];
    swprintf_s(name, 64, L"T:\\dg-%u.bin", id);
    const DWORD bytes = 2 * 1024 * 1024;
    BYTE *data = VirtualAlloc(NULL, bytes * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    OK(data);
    unsigned seed = id + 6724;
    for (DWORD i = 0; i < bytes; i += 4)
    {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        memcpy(data + i, &seed, 4);
    }
    HANDLE file = CreateFile(name, GENERIC_WRITE, 0, NULL, CREATE_NEW, flags, NULL);
    OK(file != INVALID_HANDLE_VALUE);
    LARGE_INTEGER start, end;
    DWORD n;
    QueryPerformanceCounter(&start);
    DWORD chunk = mode == 4 ? 262144 : 4096;
    for (DWORD off = 0; off < bytes; off += chunk)
    {
        DWORD at = off;
        if (mode == 5)
        {
            at = (off * 73) % bytes;
            LARGE_INTEGER seek;
            seek.QuadPart = at;
            OK(SetFilePointerEx(file, seek, NULL, FILE_BEGIN));
        }
        OK(WriteFile(file, data + at, chunk, &n, NULL) && n == chunk);
        if (mode == 3 && (off + 4096) % 65536 == 0)
            OK(FlushFileBuffers(file));
    }
    OK(FlushFileBuffers(file));
    OK(CloseHandle(file));
    QueryPerformanceCounter(&end);
    file = CreateFile(name, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_FLAG_NO_BUFFERING, NULL);
    OK(file != INVALID_HANDLE_VALUE);
    OK(ReadFile(file, data + bytes, bytes, &n, NULL) && n == bytes);
    OK(!memcmp(data, data + bytes, bytes));
    OK(CloseHandle(file));
    OK(DeleteFile(name));
    VirtualFree(data, 0, MEM_RELEASE);
    return (DWORD)((end.QuadPart - start.QuadPart) * 1000000 / freq.QuadPart);
}

static void checkpoint(BOOL readback)
{
    HANDLE f = CreateFile(L"T:\\proof.bin", readback ? GENERIC_READ : GENERIC_WRITE, 0, NULL,
                          readback ? OPEN_EXISTING : CREATE_NEW, 0, NULL);
    OK(f != INVALID_HANDLE_VALUE);
    BYTE data[4096], verify[4096];
    DWORD n;
    unsigned seed = 847211;
    for (unsigned i = 0; i < 1024; i++)
    {
        for (unsigned j = 0; j < sizeof(data); j += 4)
        {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            memcpy(data + j, &seed, 4);
        }
        if (readback)
        {
            OK(ReadFile(f, verify, sizeof(verify), &n, NULL) && n == sizeof(verify));
            OK(!memcmp(data, verify, sizeof(data)));
        }
        else
        {
            OK(WriteFile(f, data, sizeof(data), &n, NULL) && n == sizeof(data));
            if ((i + 1) % 64 == 0)
                OK(FlushFileBuffers(f));
        }
    }
    if (readback)
    {
        say("PASS recovered 1024 flushed pages");
        CloseHandle(f);
        return;
    }
    stats();
    say("CHECKPOINT 1024 flushed pages, appending unsynced tail");
    for (unsigned j = 0; j < 6000; j++)
    {
        OK(WriteFile(f, data, sizeof(data), &n, NULL) && n == sizeof(data));
        Sleep(5);
    }
    say("Stop window expired");
    CloseHandle(f);
}
int main(int argc, char **argv)
{
    HKEY key;
    WCHAR label[64];
    if (RegOpenKeyEx(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Control\\MiniNT", 0, KEY_READ, &key))
        return 9;
    RegCloseKey(key);
    if (!GetVolumeInformation(L"T:\\", label, 64, NULL, NULL, NULL, NULL, 0) || wcscmp(label, L"DGLAB"))
        return 10;
    serial = CreateFile(L"COM1", GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    logfile = CreateFile(
        argc == 1 ? RESULT_FILE : (!strcmp(argv[1], "verify") ? L"T:\\recovered.log" : L"T:\\checkpoint.txt"),
        GENERIC_WRITE, FILE_SHARE_READ, NULL, CREATE_NEW, 0, NULL);
    QueryPerformanceFrequency(&freq);
    say("BEGIN");
    if (argc == 2 && !strcmp(argv[1], "verify"))
    {
        checkpoint(TRUE);
        return 0;
    }
    SC_HANDLE svc = install();
    if (argc == 2 && !strcmp(argv[1], "cut"))
    {
        HR(FilterAttach(L"DgLab", L"T:", NULL, 0, NULL));
        checkpoint(FALSE);
        return 7;
    }
    for (unsigned i = 0; i < 48; ++i)
    {
        int on = ATTACH_SEQUENCE[i % 16] == '1';
        if (on)
            HR(FilterAttach(L"DgLab", L"T:", NULL, 0, NULL));
        DWORD times[6];
        for (unsigned j = 0; j < 6; ++j)
            times[j] = trial((LPVOID)(uintptr_t)(j + 6 * (i / 2)));
        say("pass %u %d %lu %lu %lu %lu %lu %lu", i, on, times[0], times[1], times[2], times[3], times[4],
            times[5]);
        if (on)
        {
            stats();
            HR(FilterDetach(L"DgLab", L"T:", NULL));
        }
    }
    HR(FilterAttach(L"DgLab", L"T:", NULL, 0, NULL));
    for (unsigned r = 0; r < 8; ++r)
    {
        HANDLE pool[8];
        for (unsigned i = 0; i < 8; i++)
        {
            pool[i] = CreateThread(NULL, 0, trial, (LPVOID)(uintptr_t)(128 + r * 8 + i), 0, NULL);
            OK(pool[i]);
        }
        OK(WaitForMultipleObjects(8, pool, TRUE, 90000) == WAIT_OBJECT_0);
        for (unsigned i = 0; i < 8; i++)
            CloseHandle(pool[i]);
        stats();
    }
    HR(FilterDetach(L"DgLab", L"T:", NULL));
    CloseHandle(port);
    SERVICE_STATUS state;
    OK(ControlService(svc, SERVICE_CONTROL_STOP, &state));
    OK(DeleteService(svc));
    CloseServiceHandle(svc);
    say("PASS 352 verified files");
    CloseHandle(logfile);
    CloseHandle(serial);
    return 0;
}
