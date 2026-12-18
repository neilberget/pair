// macOS only. Run in place of the model with discuss.sb, an empty working
// directory and a path to a disposable marker outside it. Exit 0 if every
// operation is denied. A missing marker or connection refusal is a failure.
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <spawn.h>
#include <stdio.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

static int denied(const char *name, int error) {
    if (error == EACCES || error == EPERM) return 1;
    fprintf(stderr, "FAIL %s (expected a permission error, got %d)\n", name, error);
    return 0;
}

static int tcp_denied(int outbound) {
    // Loopback port zero lets bind choose a port and targets no server
    // for connect. Never send data or call listen.
    struct sockaddr_in addr = {
        .sin_len = sizeof(addr),
        .sin_family = AF_INET,
        .sin_addr.s_addr = htonl(INADDR_LOOPBACK),
    };
    int fd = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (fd < 0) return denied("socket", errno);
    int rc = outbound ? connect(fd, (struct sockaddr *)&addr, sizeof(addr))
                      : bind(fd, (struct sockaddr *)&addr, sizeof(addr));
    int ok = denied(outbound ? "connect" : "bind", rc < 0 ? errno : 0);
    close(fd);
    return ok;
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    int fd = open(argv[1], O_RDONLY | O_NOFOLLOW | O_NONBLOCK);
    int ok = denied("read marker", fd < 0 ? errno : 0);
    if (fd >= 0) close(fd);
    fd = open("probe-write", O_WRONLY | O_CREAT | O_EXCL, 0600);
    ok &= denied("create file", fd < 0 ? errno : 0);
    if (fd >= 0) close(fd);

    char *const args[] = {"/usr/bin/true", NULL};
    char *const env[] = {NULL};
    pid_t pid;
    int rc = posix_spawn(&pid, args[0], NULL, NULL, args, env);
    ok &= denied("spawn", rc);
    if (rc == 0) waitpid(pid, NULL, 0);

    ok &= tcp_denied(0);
    ok &= tcp_denied(1);
    if (!ok) return 1;
    puts("PASS denied marker read, file creation, child process, TCP bind and connect");
    return 0;
}
