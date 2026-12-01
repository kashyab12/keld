// net_tool: the network stack an app reaches, offline. A loopback HTTP
// server runs in the tool; each layer fetches from it: getaddrinfo, a BSD
// socket, NSURLSession (CFNetwork) and an nw_connection (Network.framework,
// which first asks a routing socket for the route). Also the interface list
// (getifaddrs, if_nametoindex). The output must equal the Simulator's.
#import <Foundation/Foundation.h>
#import <Network/Network.h>
#include <arpa/inet.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <netdb.h>
#include <netinet/in.h>
#include <pthread.h>
#include <sys/socket.h>
#include <unistd.h>

static int listener;
static int port;

static void *serve(void *arg) {
    (void)arg;
    for (;;) {
        int c = accept(listener, NULL, NULL);
        if (c < 0) return NULL;
        char buf[1024];
        size_t got = 0;
        // read the request head
        while (got < sizeof buf - 1) {
            ssize_t n = read(c, buf + got, sizeof buf - 1 - got);
            if (n <= 0) break;
            got += (size_t)n;
            buf[got] = 0;
            if (strstr(buf, "\r\n\r\n")) break;
        }
        const char *path = strncmp(buf, "GET /", 5) == 0 ? buf + 4 : "/?";
        char p[64] = {0};
        sscanf(path, "%63s", p);
        char body[128];
        snprintf(body, sizeof body, "hello from %s\n", p);
        char head[256];
        snprintf(head, sizeof head,
                 "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n",
                 strlen(body));
        write(c, head, strlen(head));
        write(c, body, strlen(body));
        close(c);
    }
}

static void start_server(void) {
    listener = socket(AF_INET, SOCK_STREAM, 0);
    int one = 1;
    setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    struct sockaddr_in a = {.sin_len = sizeof a, .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    bind(listener, (struct sockaddr *)&a, sizeof a);
    listen(listener, 16);
    socklen_t l = sizeof a;
    getsockname(listener, (struct sockaddr *)&a, &l);
    port = ntohs(a.sin_port);
    pthread_t t;
    pthread_create(&t, NULL, serve, NULL);
}

static void resolve(void) {
    struct addrinfo hints = {.ai_socktype = SOCK_STREAM}, *res = NULL;
    int rc = getaddrinfo("localhost", "80", &hints, &res);
    int v4 = 0, v6 = 0;
    for (struct addrinfo *r = res; r; r = r->ai_next) {
        char s[64] = "";
        if (r->ai_family == AF_INET) {
            inet_ntop(AF_INET, &((struct sockaddr_in *)r->ai_addr)->sin_addr, s, sizeof s);
            v4 += strcmp(s, "127.0.0.1") == 0;
        } else if (r->ai_family == AF_INET6) {
            inet_ntop(AF_INET6, &((struct sockaddr_in6 *)r->ai_addr)->sin6_addr, s, sizeof s);
            v6 += strcmp(s, "::1") == 0;
        }
    }
    printf("getaddrinfo localhost: rc %d, 127.0.0.1 %s, ::1 %s\n", rc, v4 ? "yes" : "no", v6 ? "yes" : "no");
    if (res) freeaddrinfo(res);
    rc = getaddrinfo("127.0.0.1", "http", &hints, &res);
    printf("getaddrinfo 127.0.0.1 http: rc %d, port %d\n", rc,
           rc ? 0 : ntohs(((struct sockaddr_in *)res->ai_addr)->sin_port));
    if (res) freeaddrinfo(res);
}

static void interfaces(void) {
    struct ifaddrs *ifs = NULL;
    int rc = getifaddrs(&ifs);
    int lo4 = 0, lo6 = 0, lolink = 0;
    for (struct ifaddrs *i = ifs; i; i = i->ifa_next) {
        if (strcmp(i->ifa_name, "lo0") || !i->ifa_addr) continue;
        if (!(i->ifa_flags & IFF_LOOPBACK) || !(i->ifa_flags & IFF_UP)) continue;
        if (i->ifa_addr->sa_family == AF_INET) {
            struct sockaddr_in *s = (struct sockaddr_in *)i->ifa_addr;
            struct sockaddr_in *m = (struct sockaddr_in *)i->ifa_netmask;
            lo4 += s->sin_addr.s_addr == htonl(INADDR_LOOPBACK) && m && m->sin_addr.s_addr == htonl(0xff000000);
        } else if (i->ifa_addr->sa_family == AF_INET6) {
            lo6 += IN6_IS_ADDR_LOOPBACK(&((struct sockaddr_in6 *)i->ifa_addr)->sin6_addr);
        } else if (i->ifa_addr->sa_family == AF_LINK) {
            lolink++;
        }
    }
    printf("getifaddrs: rc %d, lo0 up+loopback: link %s, 127.0.0.1/8 %s, ::1 %s\n", rc,
           lolink ? "yes" : "no", lo4 ? "yes" : "no", lo6 ? "yes" : "no");
    if (ifs) freeifaddrs(ifs);
    unsigned idx = if_nametoindex("lo0");
    char name[IF_NAMESIZE] = "";
    printf("if_nametoindex lo0: %s, back to %s\n", idx ? "nonzero" : "0", if_indextoname(idx, name) ? name : "(none)");
}

static void raw_socket(void) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a = {.sin_len = sizeof a, .sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    int c = connect(s, (struct sockaddr *)&a, sizeof a);
    const char *req = "GET /raw HTTP/1.1\r\nHost: localhost\r\n\r\n";
    write(s, req, strlen(req));
    char buf[512] = {0};
    size_t got = 0;
    ssize_t n;
    while ((n = read(s, buf + got, sizeof buf - 1 - got)) > 0) got += (size_t)n;
    close(s);
    char *body = strstr(buf, "\r\n\r\n");
    printf("socket: connect %d, '%.15s', body '%s'\n", c, buf, body ? body + 4 : "");
}

static void url_session(void) {
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    NSString *u = [NSString stringWithFormat:@"http://localhost:%d/session", port];
    [[NSURLSession.sharedSession dataTaskWithURL:[NSURL URLWithString:u]
                               completionHandler:^(NSData *d, NSURLResponse *r, NSError *e) {
        if (e)
            printf("NSURLSession: error %s %ld\n", e.domain.UTF8String, (long)e.code);
        else
            printf("NSURLSession: status %ld, %s, body '%s'\n", (long)((NSHTTPURLResponse *)r).statusCode,
                   ((NSHTTPURLResponse *)r).MIMEType.UTF8String,
                   [[NSString alloc] initWithData:d encoding:NSUTF8StringEncoding].UTF8String);
        dispatch_semaphore_signal(sem);
    }] resume];
    if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 20 * NSEC_PER_SEC)))
        printf("NSURLSession: timeout\n");
}

static void nw(void) {
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    char ps[8];
    snprintf(ps, sizeof ps, "%d", port);
    nw_endpoint_t ep = nw_endpoint_create_host("127.0.0.1", ps);
    nw_parameters_t params = nw_parameters_create_secure_tcp(NW_PARAMETERS_DISABLE_PROTOCOL, NW_PARAMETERS_DEFAULT_CONFIGURATION);
    nw_connection_t c = nw_connection_create(ep, params);
    dispatch_queue_t q = dispatch_queue_create("nw", DISPATCH_QUEUE_SERIAL);
    nw_connection_set_queue(c, q);
    __block BOOL done = NO;
    nw_connection_set_state_changed_handler(c, ^(nw_connection_state_t st, nw_error_t err) {
        if (done) return;
        if (st == nw_connection_state_ready) {
            printf("nw_connection: ready\n");
            const char *req = "GET /nw HTTP/1.1\r\nHost: localhost\r\n\r\n";
            dispatch_data_t d = dispatch_data_create(req, strlen(req), q, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
            nw_connection_send(c, d, NW_CONNECTION_DEFAULT_MESSAGE_CONTEXT, true, ^(nw_error_t e) { (void)e; });
            __block NSMutableData *all = [NSMutableData data];
            __block void (^more)(void);
            more = ^{
                nw_connection_receive(c, 1, 4096, ^(dispatch_data_t content, nw_content_context_t ctx, bool complete, nw_error_t e) {
                    (void)ctx;
                    if (content)
                        dispatch_data_apply(content, ^bool(dispatch_data_t r, size_t o, const void *b, size_t l) {
                            (void)r; (void)o;
                            [all appendBytes:b length:l];
                            return true;
                        });
                    if (complete || e) {
                        NSString *s = [[NSString alloc] initWithData:all encoding:NSUTF8StringEncoding];
                        NSRange r = [s rangeOfString:@"\r\n\r\n"];
                        printf("nw_connection: '%s', body '%s'\n", [s substringToIndex:15].UTF8String,
                               r.location == NSNotFound ? "" : [s substringFromIndex:r.location + 4].UTF8String);
                        done = YES;
                        more = nil; // the block held itself until here
                        dispatch_semaphore_signal(sem);
                    } else {
                        more();
                    }
                });
            };
            more();
        } else if (st == nw_connection_state_failed || st == nw_connection_state_waiting) {
            printf("nw_connection: state %d error %d\n", st, err ? nw_error_get_error_code(err) : 0);
            done = YES;
            dispatch_semaphore_signal(sem);
        }
    });
    nw_connection_start(c);
    if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 20 * NSEC_PER_SEC)))
        printf("nw_connection: timeout\n");
    nw_connection_cancel(c);
}

int main(void) {
    @autoreleasepool {
        setvbuf(stdout, NULL, _IOLBF, 0);
        start_server();
        resolve();
        interfaces();
        raw_socket();
        url_session();
        nw();
        printf("done\n");
    }
    return 0;
}
