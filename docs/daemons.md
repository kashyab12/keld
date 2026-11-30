# Networking and system daemons

Real apps reach the network through URLSession (CFNetwork) and
Network.framework, and check TLS certificates through Security.framework,
which asks the trustd daemon. On a Mac the Simulator's processes get all of
this from the host kernel and from daemons the Simulator runs. Under Sable
the Darwin layer answers the kernel parts itself, and runs the runtime's own
daemons as Sable processes of their own, joined to the app by a Mach bridge.

What runs: unmodified apps load data over HTTP and HTTPS (Hackers shows the
live Hacker News front page through sabled), and certificate failures
(expired, self-signed, untrusted root, wrong host) fail with the same errors
as on the Simulator.

## Networking (darwin/net.rs, socket.rs, kq.rs)

- **Interfaces.** `getifaddrs` and `if_nametoindex` read
  `sysctl {CTL_NET, PF_ROUTE, 0, af, NET_RT_IFLIST|NET_RT_IFLIST2, index}`.
  Sable answers from a snapshot of the host's interfaces taken before the
  sandbox closes /etc and the interface ioctls (inside the app's network
  namespace when it has one). Darwin names: `lo` is `lo0`, the default
  route's interface `en0`, others `en1`, ...; indexes are Linux's.
- **Routing sockets.** Network.framework's simulator path evaluator
  (`nw_path_simulator_get_path_result`) asks a `PF_ROUTE` socket, with
  `RTM_GET_SILENT`, which interface a destination is routed through. Without
  an answer every connection stays "waiting" and URLSession fails with -1009.
  Sable answers RTM_GET/GET_SILENT/GET2 during the `write`, as XNU queues the
  reply, from the routing table.
- **Names.** libinfo's `getaddrinfo` and Network.framework resolve through
  mDNSResponder's Unix socket (`/var/run/mDNSResponder`). Sable answers that
  client protocol itself (shared connections, whose error sockets come with
  SCM_RIGHTS; query, getaddrinfo, cancel, getproperty) with its own small
  resolver: the hosts file, then the host's resolv.conf servers over UDP
  (TCP when truncated). Like mDNSResponder with SuppressUnusable, it gives no
  AAAA answers when the host has no IPv6 route (except for local names).
- **Sockets.** sendmsg/recvmsg carry SCM_RIGHTS; kqueue has EVFILT_SOCK
  (connected, read/write closed, reset, disconnected); getsockopt answers
  TCP_CONNECTION_INFO and TCP_INFO from Linux's tcp_info; Darwin's
  IPPROTO_TCP and IPPROTO_IP option numbers are mapped (they differ from
  Linux past TCP_MAXSEG).
- **Policy.** `SABLE_NETWORK=off|loopback|on|open`. The engine's default is
  `loopback` (only the app's own loopback where the host allows a network
  namespace); sabled gives its phones `SABLE_PHONE_NETWORK`, default `on`:
  the internet, with connect, sendto and sendmsg to link-local, metadata,
  private (RFC 1918, CGNAT, ULA), loopback, 0/8 and multicast addresses
  refused with EHOSTUNREACH. For the well-known NAT64 prefix `64:ff9b::/96`,
  the filter checks the embedded IPv4 address. Filtered mode treats the
  operator-defined translation range `64:ff9b:1::/48` as local because its
  mapping depends on the network. Each process logs the
  first 64 distinct refused addresses and one notice when it skips the 65th.
  The name servers in the resolv.conf snapshot stay reachable on port 53,
  including their IPv4-mapped forms. `open` is
  the host's network unfiltered. The filter is Sable's own, in the emulated
  socket calls: not a boundary against native code that makes the Linux
  call itself ([deploy.md](deploy.md) has the host firewall rule that is).
  Landlock lets apps read /etc/hosts, /etc/services and /etc/protocols, as a
  Simulator process reads the Mac's.

## The daemon host (darwin/daemons.rs, bridge.rs)

```
app (sable sim)                      broker                 trustd (sable sim --bridge-fd)
 bootstrap lookup "com.apple.trustd"
   -> connect broker socket  ------>  start trustd if needed
                                      hand it the connection (SCM_RIGHTS) ---->
   <------------- Mach messages over the socket (bridge) -------------------->
```

- **Which daemons.** `SABLE_DAEMON_SERVICES` (comma-separated; default
  `com.apple.trustd,com.apple.containermanagerd`). The broker reads program, environment and services
  from the runtime's `System/Library/LaunchDaemons/*.plist`. A daemon is the
  runtime's own executable (`/usr/libexec/trustd`) in a `sable sim` of its
  own, confined like an app (its runtime read-only, its own data directory
  read-write, the same network policy). `SABLE_DAEMONS=off` turns daemons off.
- **Who starts it.** sabled runs one broker per runtime for its phones
  (`$SABLE_HOME/daemons/<id>/`, a directory only its user can enter) and
  gives launches and zygote templates `SABLE_DAEMON_SOCK`. A daemon starts on
  the first lookup of one of its services. Phones on the same runtime share
  trustd. Each phone gets its own containermanagerd and group directories. A standalone `sable sim` starts a
  broker of its own (`/tmp/sable-daemons-PID`, removed when it exits). A
  broker exits when its owner does; its daemons exit with it. A daemon that
  dies is started again on the next lookup (libxpc looks the service up
  again when its send right dies).
- **The bridge.** Each process keeps its own port namespace (mach.rs). A
  port the other side owns is a proxy (`Kind::Remote`); a message sent to it
  is serialized with every right it carries and queued on the real port over
  there. Rights travel as the sender's port (the receiver makes or reuses a
  proxy), the receiver's own port (so its name stays the same), or a moved
  receive right (the receiver makes a real port and the sender's name
  becomes a proxy for it, forwarding anything queued on it). Send and
  send-once rights, receive rights, OOL memory (by value) and OOL port arrays
  are carried; port sets stay local and take received receive rights like
  any other. Dead-name notifications fire for proxies whose port died or
  whose connection closed; no-senders notifications fire for receive rights
  that moved in when the connection holding their only send rights closes
  (that is how trustd learns that an app went away). Sable keeps no right
  counts inside one process, so a port's local senders are not counted.

## Shared app groups

The runtime’s containermanagerd creates `Containers/Shared/AppGroup/<UUID>`
under the phone’s data directory. Apps that declare the same group get the
same directory on that phone. An undeclared group returns `nil` from
`FileManager.containerURL(forSecurityApplicationGroupIdentifier:)`.
Packaged apps using `UserDefaults(suiteName:)` persist their suite plist
under the group’s `Library/Preferences` directory.

The launcher records the app’s executable and phone before guest code runs.
The broker matches the connecting Linux process to that record and supplies
its audit token to the daemon. When containermanagerd checks a caller’s
signing identity and entitlements, Sable reads them from that executable.

## Evidence (clean c8g Graviton, iOS 27.2, 2026-11-30)

- Two signed UIKit apps with different bundle IDs shared a file and a suite
  preference on one Graviton phone. The reader found neither on a second
  phone. The declared group was granted and the undeclared group returned
  `nil` on both Sable and Apple’s Simulator. The command-line fixtures in
  `fixtures/sim/groups/` check the same grant, denial and cross-process reads.
- `fixtures/sim/net_tool.m` (loopback HTTP server fetched through
  getaddrinfo, a socket, NSURLSession and nw_connection, plus getifaddrs) and
  `fixtures/sim/trust_tool.m` (nine SecTrust evaluations of embedded chains
  with network fetches off and a fixed date: github.com's real chain trusted,
  leaf-only, wrong host, expired, self-signed, private CA) print exactly what
  the Simulator prints, 5 of 5 runs each. With `SABLE_DAEMONS=off` every
  trust_tool evaluation fails (-26276).
- URLSession against local TLS servers with test certificates, 3 runs each,
  identical to the Simulator: self-signed -1202/-9807, untrusted root
  -1202/-9807 (by name and by address), expired -1202/-9813, wrong host
  -1202/-9807. Public hosts (apple.com, github.com, news.ycombinator.com,
  hacker-news.firebaseio.com, wikipedia.org) return 200 on both; badssl.com
  flakes the same way on both (-1200/-9816, timeouts), so it is not used.
- trustd killed with SIGKILL between two requests: the next request starts
  a new one (567 ms) and succeeds. Two apps on one broker share one trustd.
- Cost: trustd 6.2 MB private dirty, the broker 0.4 MB, once per sabled (per
  tenant); the dyld cache they map is the same file the apps map, shared
  page cache (PSS splits it). An app pays nothing until it uses a daemon,
  then 0.74 MB private dirty and two threads (TLS included). trustd's first
  evaluation takes about 620 ms (process start and initialization), later
  ones 9 ms.

## Not done yet

- Daemons start with exec, not from a zygote template, so the first
  evaluation per tenant pays trustd's start (about 620 ms).
- Daemons run under the app sandbox role; a profile of their own (no frame
  ring or input, only their bridge socket) is not written yet.
- notifyd, cfprefsd (CoreFoundation runs one
  in-process today), securityd and nsurlsessiond (background sessions) have
  not been tried through the bridge.
- No right counting inside a process: no-senders only fires when a peer
  connection closes, and send-possible notifications are not supported.
