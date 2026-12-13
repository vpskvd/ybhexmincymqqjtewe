#include <Windows.h>

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID)
{
    if (reason != DLL_PROCESS_ATTACH) return TRUE;
    DisableThreadLibraryCalls(instance);
    constexpr SIZE_T size = 0x3501000;
    auto* base = reinterpret_cast<unsigned char*>(0x412A0000);
    // Model the inspected wrapper's fallback: its initial reserve+commit fails,
    // but an exact precommitted PRIVATE/RWX region is accepted and populated.
    if (VirtualAlloc(base, size, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE))
        return FALSE;
    MEMORY_BASIC_INFORMATION info{};
    if (VirtualQuery(base, &info, sizeof(info)) != sizeof(info)
        || info.BaseAddress != base || info.AllocationBase != base
        || info.RegionSize < size || info.State != MEM_COMMIT
        || info.Type != MEM_PRIVATE || info.Protect != PAGE_EXECUTE_READWRITE)
        return FALSE;
    base[0] = 0x4E;
    base[size - 1] = 0x4C;
    return TRUE;
}
