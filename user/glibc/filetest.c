/* Linux ABI 验收程序（VFS + fd 表）。
 *
 * 与 hello.c 用同一条构建命令（主机 gcc -static 链接真实 glibc），验证的是
 * 0.4.0 的内核 VFS：glibc 的 open/fstat/read/isatty/opendir/readdir 全部
 * 落到内核的只读 ramfs 与每进程 fd 表上。每行输出都有固定前缀，供
 * tests/linux-compat.sh 直接匹配。
 */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

int main(void) {
    int fd = open("/etc/motd", O_RDONLY);
    if (fd < 0) {
        printf("filetest: open /etc/motd failed (%d)\n", errno);
        return 1;
    }

    struct stat st;
    if (fstat(fd, &st) != 0) {
        printf("filetest: fstat failed (%d)\n", errno);
        return 1;
    }
    printf("filetest: /etc/motd regular=%d size=%lld\n",
           S_ISREG(st.st_mode) ? 1 : 0, (long long)st.st_size);

    char buf[128];
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    if (n <= 0) {
        printf("filetest: read failed (%d)\n", errno);
        return 1;
    }
    buf[n] = 0;
    char *nl = strchr(buf, '\n');
    if (nl != NULL) {
        *nl = 0;
    }
    printf("filetest: first line: %s\n", buf);
    close(fd);

    /* 关闭后的 fd 必须立刻失效（fd 表不是「永远有效」的假实现） */
    errno = 0;
    if (read(fd, buf, sizeof(buf)) >= 0 || errno != EBADF) {
        printf("filetest: closed fd still readable (errno=%d)\n", errno);
        return 1;
    }
    printf("filetest: closed fd rejected with EBADF\n");

    printf("filetest: stdout isatty=%d\n", isatty(STDOUT_FILENO) ? 1 : 0);

    DIR *dir = opendir("/etc");
    if (dir == NULL) {
        printf("filetest: opendir /etc failed (%d)\n", errno);
        return 1;
    }
    struct dirent *entry;
    int count = 0;
    while ((entry = readdir(dir)) != NULL) {
        if (entry->d_name[0] == '.') {
            continue;
        }
        printf("filetest: readdir /etc -> %s\n", entry->d_name);
        count++;
    }
    closedir(dir);
    printf("filetest: readdir entries=%d\n", count);

    errno = 0;
    int missing = open("/no/such/file", O_RDONLY);
    printf("filetest: missing path fd=%d errno=%d\n", missing, errno);

    return 0;
}
