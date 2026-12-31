#pragma once

#include <climits>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <unistd.h>

// Android gives us a readable descriptor, but SELinux can prohibit opening
// that inode again (including through procfs). Keep the original descriptor
// alive in Kotlin and hand the GGUF readers independent, closeable duplicates.
// The private loader accepts only verified GGUFs on this route.
inline int model_descriptor(const char *path) {
    constexpr char prefix[] = "/proc/self/fd/";
    if (std::strncmp(path, prefix, sizeof(prefix) - 1) != 0) return -1;
    char *end;
    const long fd = std::strtol(path + sizeof(prefix) - 1, &end, 10);
    return *end == '\0' && fd > 2 && fd <= INT_MAX ? static_cast<int>(fd) : -1;
}

inline int open_model_file(const char *path) {
    const int fd = model_descriptor(path);
    return fd < 0 ? ::open(path, O_RDONLY | O_CLOEXEC) : ::fcntl(fd, F_DUPFD_CLOEXEC, 0);
}

inline FILE *open_model_stream(const char *path) {
    const int fd = open_model_file(path);
    if (fd < 0) return nullptr;
    // dup shares the current offset. The GGUF metadata passes are serial,
    // tensor reads use mmap/pread, and the original handle is never reused.
    if (::lseek(fd, 0, SEEK_SET) == 0) {
        if (FILE *stream = ::fdopen(fd, "rb")) return stream;
    }
    ::close(fd);
    return nullptr;
}
