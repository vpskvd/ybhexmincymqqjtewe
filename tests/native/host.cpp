#include <Windows.h>
#include <cstdio>
#include <cstring>

int main(int argc, char** argv)
{
    if (argc > 1 && std::strcmp(argv[1], "--claim-fixed-range") == 0) {
        // Same address/size as the inspected v1 wrapper, used only in our host.
        void* allocation = VirtualAlloc(reinterpret_cast<void*>(0x412A0000),
            0x3501000, MEM_RESERVE, PAGE_READWRITE);
        std::puts(allocation ? "claimed" : "blocked");
        std::fflush(stdout);
    }
    Sleep(30000);
    return 0;
}
