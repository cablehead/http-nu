<!-- LOGO -->
<h1>
<p align="center">
  <a href="https://http-nu.cross.stream">
    <img alt="http-nu" src="./www/assets/og.png" />
  </a>
  <br><br>
  http-nu
</h1>
  <p align="center">
    The surprisingly performant, <a href="https://www.nushell.sh">Nushell</a>-scriptable, <a href="https://cross.stream">cross.stream</a>-powered, <a href="https://data-star.dev">Datastar</a>-ready HTTP server that fits in your back pocket.
    <br />
    <a href="#install">Install</a>
    ·
    <a href="#reference">Reference</a>
    ·
    <a href="https://discord.com/invite/YNbScHBHrh">Discord</a>
  </p>
</p>

<p align="center">
  <a href="https://github.com/cablehead/http-nu/actions/workflows/ci.yml">
    <img src="https://github.com/cablehead/http-nu/actions/workflows/ci.yml/badge.svg" alt="CI">
  </a>
  <a href="https://discord.com/invite/YNbScHBHrh">
    <img src="https://img.shields.io/discord/1182364431435436042?logo=discord" alt="Discord">
  </a>
  <a href="https://crates.io/crates/http-nu">
    <img src="https://img.shields.io/crates/v/http-nu.svg" alt="Crates">
  </a>
</p>

---

<!-- BEGIN mktoc -->

- [Install](#install)
  - [eget](#eget)
  - [mise](#mise)
  - [Homebrew (macOS)](#homebrew-macos)
  - [cargo](#cargo)
  - [Nix](#nix)
  - [GET: Hello world](#get-hello-world)
  - [UNIX domain sockets](#unix-domain-sockets)
- [Requests & responses](#requests--responses)
  - [POST: echo](#post-echo)
  - [Reading from stdin](#reading-from-stdin)
  - [Request metadata](#request-metadata)
  - [Response metadata](#response-metadata)
  - [Content-Type Inference](#content-type-inference)
- [Streaming & events](#streaming--events)
  - [Streaming responses](#streaming-responses)
  - [server-sent events](#server-sent-events)
  - [Streaming Input](#streaming-input)
- [Serving & operations](#serving--operations)
  - [Watch Mode](#watch-mode)
  - [Serving Static Files](#serving-static-files)
  - [Logging](#logging)
  - [Trusted Proxies](#trusted-proxies)
  - [TLS Support](#tls-support)
- [State & storage](#state--storage)
  - [In-memory SQLite](#in-memory-sqlite)
  - [Local Bus](#local-bus)
  - [Embedded cross.stream (full featured Persistent Event Stream)](#embedded-crossstream-full-featured-persistent-event-stream)
- [Reverse Proxy](#reverse-proxy)
  - [Basic Usage](#basic-usage)
  - [Configuration Options](#configuration-options)
  - [Examples](#examples)
- [Templates & output](#templates--output)
  - [Templates](#templates)
  - [Syntax Highlighting](#syntax-highlighting)
  - [Markdown](#markdown)
- [Embedded Modules](#embedded-modules)
  - [Routing](#routing)
  - [HTML DSL](#html-dsl)
  - [Datastar SDK](#datastar-sdk)
  - [Responses](#responses)
  - [Cookies](#cookies)
  - [Documentation sites](#documentation-sites)
- [Extending & eval](#extending--eval)
  - [Eval Subcommand](#eval-subcommand)
  - [Editor Support](#editor-support)
  - [Plugins](#plugins)
  - [Module Paths](#module-paths)
  - [Runtime Constants](#runtime-constants)
  - [Evaluating User-Submitted Scripts](#evaluating-user-submitted-scripts)
  - [Building and Releases](#building-and-releases)
  - [History](#history)

<!-- END mktoc -->

## Install

### [eget](https://github.com/zyedidia/eget)

```bash
eget cablehead/http-nu
```

### [mise](https://mise.jdx.dev)

```bash
mise use -g github:cablehead/http-nu
```

### Homebrew (macOS)

```bash
# Homebrew now asks you to trust a third-party tap before installing from it
brew trust --formula cablehead/tap/http-nu
# or if you use a few of cablehead's projects, and trust me 😆, the whole tap
# brew trust cablehead/tap
brew install cablehead/tap/http-nu
```

### cargo

For fast installation using pre-built binaries:

```bash
cargo binstall http-nu
```

Or build from source:

```bash
cargo install http-nu --locked
```

### Nix

```bash
nix-shell -p http-nu
```

http-nu is available in [nixpkgs](https://github.com/NixOS/nixpkgs). For
packaging and maintenance documentation, see
[NIXOS_PACKAGING_GUIDE.md](NIXOS_PACKAGING_GUIDE.md).

### GET: Hello world

```bash
$ http-nu :3001 -c '{|req| "Hello world"}'
$ curl -s localhost:3001
Hello world
```

Or from a file:

```bash
$ http-nu :3001 ./serve.nu
```

Try the [live examples](https://http-nu.cross.stream/examples/) or run them
locally with the [examples hub](examples/README.md):

```bash
$ http-nu --datastar :3001 examples/serve.nu
$ http-nu --datastar --store ./store :3001 examples/serve.nu  # enables store-dependent examples
```

You can also run a command or pipeline without starting a server, handy for
trying the examples throughout these docs:

```bash
$ http-nu eval -c '1 + 2'
3
```

See [Eval Subcommand](#eval-subcommand) for details.

### UNIX domain sockets

```bash
$ http-nu ./sock -c '{|req| "Hello world"}'
$ curl -s --unix-socket ./sock localhost
Hello world
```

## Requests & responses

Read the request, shape the response, and infer content types.

### POST: echo

```bash
$ http-nu :3001 -c '{|req| $in}'
$ curl -s -d Hai localhost:3001
Hai
```

### Reading from stdin

Pass `-` to read the script from stdin:

```bash
$ echo '{|req| "hello"}' | http-nu :3001 -
```

With `-w`, send null-terminated scripts to hot-reload the handler:

```bash
$ (printf '{|req| "v1"}\0'; sleep 5; printf '{|req| "v2"}') | http-nu :3001 - -w
```

Each `\0`-terminated script replaces the handler.

### Request metadata

The Request metadata is passed as an argument to the closure.

```bash
$ http-nu :3001 -c '{|req| $req}'
$ curl -s 'localhost:3001/segment?foo=bar&abc=123' # or
$ http get 'http://localhost:3001/segment?foo=bar&abc=123'
─────────────┬───────────────────────────────
 proto       │ HTTP/1.1
 method      │ GET
 uri         │ /segment?foo=bar&abc=123
 path        │ /segment
 remote_ip   │ 127.0.0.1
 remote_port │ 52007
 trusted_ip  │ 127.0.0.1
             │ ────────────┬────────────────
 headers     │  host       │ localhost:3001
             │  user-agent │ curl/8.7.1
             │  accept     │ */*
             │ ────────────┴────────────────
             │ ─────┬─────
 query       │  abc │ 123
             │  foo │ bar
             │ ─────┴─────
─────────────┴───────────────────────────────

$ http-nu :3001 -c '{|req| $"hello: ($req.path)"}'
$ http get 'http://localhost:3001/yello'
hello: /yello
```

### Response metadata

Set HTTP response status and headers using nushell's pipeline metadata:

```nushell
"body" | metadata set { merge {'http.response': {
  status: <number>  # Optional, defaults to 204 if body is empty, 200 otherwise
  headers: {        # Optional, HTTP headers
    <key>: <value>  # Single value: "text/plain"
    <key>: [<value>, <value>]  # Multiple values: ["cookie1=a", "cookie2=b"]
  }
}} }
```

Header values can be strings or lists of strings. Multiple values (e.g.,
Set-Cookie) are sent as separate HTTP headers per RFC 6265.

```bash
$ http-nu :3001 -c '{|req| "sorry, eh" | metadata set { merge {"http.response": {status: 404}} }}'
$ curl -si localhost:3001
HTTP/1.1 404 Not Found
transfer-encoding: chunked
date: Fri, 31 Jan 2025 08:20:28 GMT

sorry, eh
```

Multi-value headers:

```nushell
"cookies set" | metadata set { merge {'http.response': {
  headers: {
    "Set-Cookie": ["session=abc; Path=/", "token=xyz; Secure"]
  }
}} }
```

`merge` puts in a whole new `http.response`, so it drops anything set earlier,
such as a cookie from `cookie set`. [`response set`](#responses) keeps it.

### Content-Type Inference

Content-type is determined in the following order of precedence:

1. Headers set via `http.response` metadata:
   ```nushell
   "body" | metadata set { merge {'http.response': {
     headers: {"Content-Type": "text/plain"}
   }} }
   ```

2. Pipeline metadata content-type (e.g., from `to yaml` or
   `metadata set --content-type`)

3. Inferred from value type:
   - Record -> `application/json`
   - List -> `application/json` (JSON array)
   - Stream of records -> `application/x-ndjson` (JSONL)
   - Binary or byte stream -> `application/octet-stream`
   - Empty (null) -> no Content-Type header

4. Default: `text/html; charset=utf-8`

Examples:

```nushell
# 1. Explicit header takes precedence
{|req| {foo: "bar"} | metadata set { merge {'http.response': {headers: {"Content-Type": "text/plain"}}} } }

# 2. Pipeline metadata
{|req| ls | to yaml }  # Returns as application/x-yaml

# 3. Inferred from value type
{|req| {foo: "bar"} }                 # Record -> application/json
{|req| [{a: 1}, {b: 2}, {c: 3}] }     # List -> application/json (array)
{|req| 1..10 | each { {n: $in} } }    # Stream of records -> application/x-ndjson
{|req| 0x[deadbeef] }                 # Binary -> application/octet-stream
{|req| null }                         # Empty -> no Content-Type header

# 4. Default
{|req| "Hello" }  # Returns as text/html; charset=utf-8
```

To consume a JSONL endpoint from Nushell:

```nushell
http get http://localhost:3001 | from json --objects | each {|row| ... }
```

## Streaming & events

Stream chunks as they are produced, and push server-sent events.

### Streaming responses

Values returned by streaming pipelines (like `generate`) are sent to the client
immediately as HTTP chunks. This allows real-time data transmission without
waiting for the entire response to be ready.

```bash
$ http-nu :3001 -c '{|req|
  generate {|_|
    sleep 1sec
    {out: (date now | to text | $in + "\n") next: true }
  } true
}'
$ curl -s localhost:3001
Fri, 31 Jan 2025 03:47:59 -0500 (now)
Fri, 31 Jan 2025 03:48:00 -0500 (now)
Fri, 31 Jan 2025 03:48:01 -0500 (now)
Fri, 31 Jan 2025 03:48:02 -0500 (now)
Fri, 31 Jan 2025 03:48:03 -0500 (now)
...
```

### [server-sent events](https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events/Using_server-sent_events)

Use the `to sse` command to format records for the `text/event-stream` protocol.
Each input record may contain the optional fields `data`, `id`, `event`, and
`retry` which will be emitted in the resulting stream.

#### `to sse`

Converts `{data? id? event? retry?}` records into SSE format. Non-string `data`
values are serialized to JSON.

Auto-sets response headers: `content-type: text/event-stream`,
`cache-control: no-cache`, `connection: keep-alive`.

| input  | output |
| ------ | ------ |
| record | string |

Examples

```bash
> {data: 'hello'} | to sse
data: hello

> {id: 1 event: greet data: 'hi'} | to sse
id: 1
event: greet
data: hi

> {data: "foo\nbar"} | to sse
data: foo
data: bar

> {data: [1 2 3]} | to sse
data: [1,2,3]
```

```bash
# Note: `to sse` automatically sets content-type: text/event-stream
$ http-nu :3001 -c '{|req|
  tail -F source.json | lines | from json | to sse
}'

# simulate generating events in a seperate process
$ loop {
  {date: (date now)} | to json -r | $in + "\n" | save -a source.json
  sleep 1sec
}

$ curl -si localhost:3001/
HTTP/1.1 200 OK
content-type: text/event-stream
transfer-encoding: chunked
date: Fri, 31 Jan 2025 09:01:20 GMT

data: {"date":"2025-01-31 04:01:23.371514 -05:00"}

data: {"date":"2025-01-31 04:01:24.376864 -05:00"}

data: {"date":"2025-01-31 04:01:25.382756 -05:00"}

data: {"date":"2025-01-31 04:01:26.385418 -05:00"}

data: {"date":"2025-01-31 04:01:27.387723 -05:00"}

data: {"date":"2025-01-31 04:01:28.390407 -05:00"}
...
```

### Streaming Input

In Nushell, input only streams when received implicitly. Referencing `$in`
collects the entire input into memory.

```nushell
# Streams: command receives input implicitly
{|req| from json }

# Buffers: $in collects before piping
{|req| $in | from json }
```

## Serving & operations

Serve files, watch for changes, log requests, trust proxies, and enable TLS.

### Watch Mode

Use `-w` / `--watch` to automatically reload when files change:

```bash
$ http-nu :3001 -w ./serve.nu
```

This watches the script's directory for any changes (including included files)
and hot-reloads the handler. Active [SSE connections](#server-sent-events) are
aborted on reload to trigger client reconnection.

> [!WARNING]
> The watch is recursive: keep only files that should trigger a reload in the
> script's directory (`serve.nu`, `templates/`, `static/`, ...). Anything else
> that churns there reloads the handler too.

### Serving Static Files

#### `.static <root> <path> [--fallback <file>]`

You can serve the files in a directory with `.static`, giving it the directory
and the request path:

```bash
$ http-nu :3001 -c '{|req| .static ./site $req.path}'
$ curl -s localhost:3001/docs/
<h1>docs</h1>
$ curl -sI localhost:3001/docs
HTTP/1.1 308 Permanent Redirect
location: docs/
```

`.static` is the response, so anything the closure returns after it is ignored.

For a single page app, `--fallback` serves a file for any path that has nothing
behind it, so the app's own router can take over:

```bash
$ http-nu :3001 -c '{|req| .static ./site $req.path --fallback index.html}'
$ curl -s localhost:3001/settings
<h1>home</h1>
```

`.static` sends an ETag, so a browser that already has the file gets a
`304 Not Modified` back. It also compresses text with brotli when the browser
asks for it, and answers range requests, which Safari needs to play video.

#### `.static-href <root> <path>`

`.static-href` gives you a file's path with a version on the end, taken from a
hash of the file:

```bash
$ http-nu :3001 -c '{|req|
  if $req.path == "/" {
    $"<link rel=stylesheet href=(.static-href ./site /style.css)>"
  } else {
    .static ./site $req.path
  }
}'
$ curl -s localhost:3001/
<link rel=stylesheet href=/style.css?v=f279778f>
$ curl -sI 'localhost:3001/style.css?v=f279778f' | grep cache-control
cache-control: public, max-age=31536000, immutable
```

When the version matches, `.static` tells the browser to keep the file for a
year. Change the file and its version changes too, so the next page load fetches
the new one.

### Logging

Control log output with `--log-format`:

- `human` (default): Live-updating terminal output with startup banner,
  per-request progress lines showing timestamp, IP, method, path, status,
  timing, and bytes
- `jsonl`: Structured JSON lines with `scru128` stamps for log aggregation

Each request emits 3 phases: **request** (received), **response** (headers
sent), **complete** (body finished).

**Human format**

<img width="1835" alt="human format logging output" src="https://github.com/user-attachments/assets/af4f3022-f362-4c93-82c0-5d18ffb3d9ac" />

**JSONL format**

Events share a `request_id` for correlation:

```bash
$ http-nu --log-format jsonl :3001 '{|req| "hello"}'
{"stamp":"...","message":"started","address":"http://127.0.0.1:3001","startup_ms":42}
{"stamp":"...","message":"request","request_id":"...","method":"GET","path":"/","request":{...}}
{"stamp":"...","message":"response","request_id":"...","status":200,"headers":{...},"latency_ms":1}
{"stamp":"...","message":"complete","request_id":"...","bytes":5,"duration_ms":2}
```

Lifecycle events: `started`, `reloaded`, `stopping`, `stopped`, `stop_timed_out`

With `--store`, `started` also carries `store_ms`: how long opening the store
took, which `startup_ms` doesn't count.

Only these headers are logged, for both requests and responses: `host`,
`user-agent`, `accept`, `content-type`, `content-length`, `content-encoding`,
`cache-control`. Query values are logged empty: `/p?token=abc&page=2` is logged
as `/p?token=&page=`. `--log-headers` sets a different list:

```bash
$ http-nu --log-format jsonl --log-headers host,user-agent,x-request-id :3001 ./serve.nu
```

The `print` command outputs to the logging system (appears as `message: "print"`
in JSONL).

Errors are log events too (`message: "error"`): a script that fails to load or
to handle a request, connection and store failures, and panics. With
`--log-format jsonl` they are JSON lines on stdout like everything else, so
stderr is left for bad command-line flags. An error the server can't run past is
written out before it exits.

### Trusted Proxies

When behind a reverse proxy, use `--trust-proxy` to extract client IP from
`X-Forwarded-For`. Accepts CIDR notation, repeatable:

```bash
$ http-nu --trust-proxy 10.0.0.0/8 --trust-proxy 192.168.0.0/16 :3001 '{|req| $req.trusted_ip}'
```

The `trusted_ip` field is resolved by parsing `X-Forwarded-For` right-to-left,
stopping at the first IP not in a trusted range. Falls back to `remote_ip` when:

- No `--trust-proxy` flags provided
- Remote IP is not in trusted ranges
- No `X-Forwarded-For` header present

### TLS Support

Enable TLS by providing a PEM file containing both certificate and private key:

```bash
$ http-nu :3001 --tls combined.pem -c '{|req| "Secure Hello"}'
$ curl -k https://localhost:3001
Secure Hello
```

Generate a self-signed certificate for testing:

```bash
$ openssl req -x509 -newkey rsa:4096 -keyout key.pem -out cert.pem -days 365 -nodes
$ cat cert.pem key.pem > combined.pem
```

HTTP/2 is automatically enabled for TLS connections:

```bash
$ curl -k --http2 -si https://localhost:3001 | head -1
HTTP/2 200
```

#### Client certificates (mutual TLS)

`--tls-client-ca` takes a PEM file of certificate authorities. Each client must
then show a certificate one of them signed. Without one, or with one from
another authority, the TLS handshake fails and the closure never runs. The
client's certificate reaches the closure as `$req.client_cert`:

```bash
$ http-nu :3001 --tls combined.pem --tls-client-ca ca.pem -c '{|req| $req.client_cert.subject}'
$ curl -k --cert alice.pem https://localhost:3001
O=http-nu tests, CN=alice
```

`$req.client_cert` holds the certificate's `subject`, `issuer`, `serial`,
`not_after` (a date) and `sha256` (its fingerprint, in hex).

With `--tls-client-optional`, a client without a certificate connects too, and
its requests have no `$req.client_cert`. A certificate it does show must still
come from one of the authorities:

```bash
$ http-nu :3001 --tls combined.pem --tls-client-ca ca.pem --tls-client-optional -c '{|req| $req.client_cert?.subject? | default "anonymous"}'
$ curl -k https://localhost:3001
anonymous
$ curl -k --cert alice.pem https://localhost:3001
O=http-nu tests, CN=alice
```

`tests/gen-mtls-certs.sh` makes an authority and certificates to try it with.
The authorities file is read once, when http-nu starts. `--tls-client-ca` takes
one file: to accept clients of several authorities, put each authority's
certificate in it, one after another:

```nushell
[ca-one.pem ca-two.pem] | each { open --raw } | str join | save ca.pem
```

## State & storage

Keep state across requests: in-memory SQLite, an ephemeral bus, and a durable
event store.

### In-memory SQLite

Nushell's [`stor`](https://www.nushell.sh/commands/docs/stor.html) commands
provide an in-memory SQLite database that persists across requests. Create
tables, insert rows, and query data -- all without external dependencies.

```bash
$ http-nu :3001 -c '{|req|
  let path = $req.path

  if $path == "/setup" {
    stor create -t visits -c {path: str, ts: str} | ignore
    "table created"
  } else {
    stor insert -t visits -d {
      path: $path
      ts: (date now | format date "%Y-%m-%d %H:%M:%S")
    } | ignore
    let count = stor open | query db "select count(*) as n from visits"
    $"Visit #($count.0.n) recorded"
  }
}'

$ curl localhost:3001/setup
table created
$ curl localhost:3001/hello
Visit #1 recorded
$ curl localhost:3001/world
Visit #2 recorded
$ curl localhost:3001/hello
Visit #3 recorded
```

The database is concurrent-safe across requests. Note that `stor` is in-memory
only -- data does not survive server restarts. It is also not available between
separate calls to `http-nu eval`, though it works within a single eval
invocation. For durable persistence, use
[Embedded cross.stream](#embedded-crossstream-full-featured-persistent-event-stream).
For ephemeral pings between requests rather than rows of state, see
[Local Bus](#local-bus).

### Local Bus

In-process pub/sub for ephemeral UI events: clicks, key presses, form input
changes -- anything the browser fires at the backend that you don't need to
remember. Always available; no flag required.

For a persistent event stream as the source of truth, see
[Embedded cross.stream](#embedded-crossstream-full-featured-persistent-event-stream).

```nushell
# Publish: pipeline value becomes the event payload
$body | .bus pub "tab-abc.compose.close"

# Subscribe: yields {topic, value} records
.bus sub                 # all topics
.bus sub "tab-abc.*"     # glob: * matches any run including dots
```

**Commands:**

| Command    | Description                                               |
| ---------- | --------------------------------------------------------- |
| `.bus pub` | Publish a value to a topic (`.bus pub <topic>`)           |
| `.bus sub` | Subscribe; optional glob pattern, yields `{topic, value}` |

Slow subscribers are disconnected on overflow; the SSE stream ends and the
client reconnects.

### Embedded cross.stream (full featured Persistent Event Stream)

Embed [cross.stream](https://www.cross.stream) for real-time state and event
streaming. Append-only frames, automatic indexing, content-addressed storage.
Enable with `--store <path>`. Add `--services` to enable xs
[actors](https://cablehead.github.io/xs/reference/actors/),
[services](https://cablehead.github.io/xs/reference/services/), and
[actions](https://cablehead.github.io/xs/reference/actions/) - external clients
can register automation via the store's API (e.g.,
`xs append ./store xs.actor.echo.create ...`).

```bash
$ http-nu :3001 --store ./store ./serve.nu
```

Use `--topic <name>` to load the handler closure from a store topic instead of a
script file. With `-w`, the server live-reloads whenever the topic is updated:

```nushell
$ http-nu :3001 --store ./store --topic serve -w
# In another terminal:
$ '{|req| "hello, world"}' | xs append ./store/sock serve
```

If the topic doesn't exist yet, the server shows a placeholder page with
instructions until a handler is appended.

Templates can also load from the store using `.mj --topic` and
`.mj compile --topic` - see [Templates](#templates).

**Commands available in handlers:**

| Command   | Description                                     |
| --------- | ----------------------------------------------- |
| `.cat`    | Read frames (`-f` follow, `-n` new, `-T` topic) |
| `.last`   | Get latest frame for topic (`--follow` stream)  |
| `.append` | Write frame to topic (`--meta` for metadata)    |
| `.get`    | Retrieve frame by ID                            |
| `.remove` | Remove frame by ID                              |
| `.cas`    | Content-addressable storage operations          |
| `.id`     | Generate/unpack/pack SCRU128 IDs                |

Set `XS_ADDR` to point these commands at another store: a store's folder, a
port, a URL or an iroh ticket. xs's
[Exposing Streams](https://www.cross.stream/docs/reference/exposing-streams/)
page says how.

**SSE with store:**

```nushell
{|req|
  .last quotes --follow
  | each {|frame| {data: $frame.meta} }
  | to sse
}
```

`to sse` pairs naturally with the [Datastar SDK](#datastar-sdk) when you want
this stream to drive live DOM updates.

**Combining with the [Local Bus](#local-bus):**

Bus events use `compose.close` or `editor.open` style UI signals; store events
record `clip.add` style facts. A single subscriber can
[`interleave`](https://www.nushell.sh/commands/docs/interleave.html) ephemeral
bus events with durable `.cat --follow` frames to see both in one stream:

```nushell
{|req|
  null | interleave
    { .bus sub "tab-abc.*" | each {|e| {origin: bus, topic: $e.topic} } }
    { .cat --follow --new  | each {|f| {origin: xs,  topic: $f.topic} } }
  | each {|ev| ... morph UI ... }
  | to sse
}
```

The leading `null |` discards the request body so `interleave` (which accepts
only `nothing` / `list<any>` input) sees what it expects. See
[Streaming Input](#streaming-input).

The bus differs from `.append` / `.cat`:

- No persistence -- restart loses bus events.
- No frame IDs, hashes, or metadata fields -- just `{topic, value}`.
- Local to the http-nu process -- when `--store` points at a remote xs, bus
  events stay local; only `.append` / `.cat` cross the wire.

See the [xs documentation](https://www.cross.stream) to learn more.

## Reverse Proxy

You can proxy HTTP requests to backend servers using the `.reverse-proxy`
command. This command takes a target URL and an optional configuration record.

When you call `.reverse-proxy`, it forwards the incoming request to the
specified backend server and returns the response. Any subsequent output in the
closure will be ignored.

**What gets forwarded:**

- HTTP method (GET, POST, PUT, etc.)
- Request path and query parameters
- All request headers (with Host header handling based on `preserve_host`)
- Request body (whatever you pipe into the command)

**Host header behavior:**

- By default: Preserves the original client's Host header
  (`preserve_host: true`)
- With `preserve_host: false`: Sets Host header to match the target backend
  hostname

### Basic Usage

```bash
# Simple proxy to backend server
$ http-nu :3001 -c '{|req| .reverse-proxy "http://localhost:8080"}'
```

### Configuration Options

The optional second parameter allows you to customize the proxy behavior:

```nushell
.reverse-proxy <target_url> {
  headers?: {<key>: <value>}     # Additional headers to add
  preserve_host?: bool           # Keep original Host header (default: true)
  strip_prefix?: string          # Remove path prefix before forwarding
  query?: {<key>: <value>}       # Replace query parameters (Nu record)
  drop_response_headers?: list<string>  # Backend response headers to leave out
}
```

### Examples

**Add custom headers:**

```bash
$ http-nu :3001 -c '{|req|
  .reverse-proxy "http://api.example.com" {
    headers: {
      "X-API-Key": "secret123"
      "X-Forwarded-Proto": "https"
    }
  }
}'
```

**API gateway with path stripping:**

```bash
$ http-nu :3001 -c '{|req|
  .reverse-proxy "http://localhost:8080" {
    strip_prefix: "/api/v1"
  }
}'
# Request to /api/v1/users becomes /users at the backend
```

**Proxy to a server on a UNIX domain socket:**

```bash
$ http-nu ./backend.sock -c '{|req| $"Path: ($req.path)"}'
$ http-nu :3001 -c '{|req| .reverse-proxy "unix:./backend.sock"}'
```

**Forward original request body:**

```bash
$ http-nu :3001 -c '{|req| .reverse-proxy "http://backend:8080"}'
# If .reverse-proxy is first in closure, original body is forwarded (implicit $in)
```

**Override request body:**

```bash
$ http-nu :3001 -c '{|req| "custom body" | .reverse-proxy "http://backend:8080"}'
# Whatever you pipe into .reverse-proxy becomes the request body
```

**Drop response headers:**

```bash
$ http-nu :3001 -c '{|req|
  .reverse-proxy "http://localhost:8080" {
    drop_response_headers: [x-frame-options content-security-policy]
  }
}'
# The backend's X-Frame-Options and Content-Security-Policy don't reach the client
```

**Modify query parameters:**

```bash
$ http-nu :3001 -c '{|req|
  .reverse-proxy "http://backend:8080" {
    query: ($req.query | upsert "context-id" "smidgeons" | reject "debug")
  }
}'
# Force context-id=smidgeons, remove debug param, preserve others
```

## Templates & output

Render templates, and turn code and Markdown into HTML.

### Templates

Render [minijinja](https://github.com/mitsuhiko/minijinja) (Jinja2-compatible)
templates. Pipe a record as context.

#### `.mj` - Render templates

Three modes: file, inline, and topic (mutually exclusive).

**File** - renders a template from disk. `{% extends %}`, `{% include %}`, and
`{% import %}` resolve from the template's directory and subdirectories only -
no parent traversal (`../`) or absolute paths.

```bash
$ http-nu :3001 -c '{|req| $req.query | .mj "templates/page.html"}'
```

**Inline** - renders the given snippet. Self-contained: no `{% extends %}`,
`{% include %}`, or `{% import %}` resolution.

```bash
$ http-nu :3001 -c '{|req| {name: "world"} | .mj --inline "Hello {{ name }}!"}'
$ curl -s localhost:3001
Hello world!
```

**Topic** (requires `--store`) - renders a template stored in a cross.stream
topic. `{% extends %}` and `{% include %}` resolve template names as topic names
from the same store.

```nushell
{|req| $req.query | .mj --topic "page.html"}
```

#### `.mj compile` / `.mj render` - Precompiled templates

Compile once, render many. Syntax errors caught at compile time. Same three
modes as `.mj`: file, `--inline`, and `--topic`.

```nushell
let tpl = (.mj compile "templates/user.html")
# or
let tpl = (.mj compile --inline "{{ name }} is {{ age }}")
# or (requires --store)
let tpl = (.mj compile --topic "user.html")

# Render with data
{name: "Alice", age: 30} | .mj render $tpl
```

Compile once outside a hot loop, render many:

```nushell
let tpl = (.mj compile --inline "{% for i in items %}{{ i }}{% endfor %}")
[{items: [1,2,3]}, {items: [4,5,6]}] | each { .mj render $tpl }
```

Compile once at handler load, render per-request:

```nushell
let page = .mj compile "templates/page.html"

{|req| $req.query | .mj render $page}
```

With HTML DSL (accepts `{__html}` records directly):

```nushell
use http-nu/html *
let tpl = .mj compile --inline (UL (_for {item: items} (LI (_var "item"))))
{items: [a b c]} | .mj render $tpl
# <ul><li>a</li><li>b</li><li>c</li></ul>
```

### Syntax Highlighting

Highlight code to HTML with CSS classes.

```bash
$ http-nu eval -c 'use http-nu/html *; PRE { "fn main() {}" | .highlight rust } | get __html'
<pre><span class="source rust">...

$ .highlight lang           # list languages
$ .highlight theme          # list themes
$ .highlight theme Dracula  # get CSS
```

### Markdown

Convert Markdown to HTML with syntax-highlighted code blocks.

```bash
$ http-nu eval -c '"# Hello **world**" | .md | get __html'
<h1>Hello <strong>world</strong></h1>
```

Addresses in text that start with `www.`, `http://` or `https://`, and email
addresses, become links, as GitHub Flavored Markdown's autolinks do:

```bash
$ http-nu eval -c '"See www.example.com or me@example.com." | .md | get __html'
<p>See <a href="http://www.example.com">www.example.com</a> or <a href="mailto:me@example.com">me@example.com</a>.</p>
```

Code blocks use `.highlight` internally:

````bash
$ http-nu eval -c '"```rust
fn main() {}
```" | .md | get __html'
<pre><code class="language-rust"><span class="source rust">...
````

## Embedded Modules

### Routing

http-nu includes an embedded routing module for declarative request handling.
The request body is available to handlers as `$in`.

```nushell
use http-nu/router *

{|req|
  dispatch $req [
    # Exact path match
    (route {path: "/health"} {|req ctx| "OK"})

    # Method + path
    (route {method: "POST", path: "/users"} {|req ctx|
      "Created" | metadata set { merge {'http.response': {status: 201}} }
    })

    # Path parameters
    (route {path-matches: "/users/:id"} {|req ctx|
      $"User: ($ctx.id)"
    })

    # Header matching
    (route {has-header: {accept: "application/json"}} {|req ctx|
      {status: "ok"}
    })

    # Closure test: a record matches and becomes ctx, null passes
    (route {|req|
      if ($req.path | str starts-with "/files/") {
        {name: ($req.path | str substring 7..)}
      }
    } {|req ctx|
      $"File: ($ctx.name)"
    })

    # Fallback (always matches)
    (route true {|req ctx|
      "Not Found" | metadata set { merge {'http.response': {status: 404}} }
    })
  ]
}
```

Routes match in order. First match wins. Closure tests return a record (match,
context passed to handler) or null (no match). If no routes match, returns
`501 Not Implemented`.

`dispatch` must come first in the closure to receive the request body, and
inside a handler put body-consuming commands (`from json`, etc.) first, since
input only streams when received implicitly (see
[Streaming Input](#streaming-input)):

```nushell
{|req|
  dispatch $req [
    (route {method: "POST"} {|req ctx|
      from json  # receives body implicitly
    })
  ]
}
```

**Mounting sub-handlers:**

`mount` serves a handler under a path prefix. Requests to `/prefix` redirect to
`/prefix/`, then the prefix is stripped before dispatching to the handler.
Sub-handlers see `$req.mount_prefix` for absolute URL reconstruction.

```nushell
let api = source api/serve.nu
let docs = source docs/serve.nu

{|req|
  dispatch $req [
    (mount "/api" $api)
    (mount "/docs" $docs)
    (route true {|req ctx| "Not Found"})
  ]
}
```

Mounts compose -- a mounted handler can mount further sub-handlers, and
`$req.mount_prefix` accumulates the full prefix chain.

The `href` helper resolves an absolute path against the current mount, so the
same handler renders correct links whether mounted or standalone:

```nushell
$req | href "/about"
# "/blog/about" when mounted under /blog, "/about" otherwise
```

### HTML DSL

Build HTML with Nushell. Lisp-style nesting with uppercase tags.

```nushell
use http-nu/html *

{|req|
  (HTML
    (HEAD (TITLE "Demo"))
    (BODY
      (H1 "Hello")
      (P {class: "intro"} "Built with Nushell")
      (UL { 1..3 | each {|n| LI $"Item ($n)" } })
    )
  )
}
```

**Important:** Wrap multi-line DSL calls in `(...)`. In Nushell, arguments on a
new line are parsed as separate commands, so `HTML` (and other tags) must be
wrapped in parentheses when their arguments span multiple lines.

`HTML` automatically prepends
[`<!DOCTYPE html>`](https://html.spec.whatwg.org/multipage/syntax.html#the-doctype).
All HTML5 elements available as uppercase commands (`DIV`, `SPAN`, `UL`, etc.).
Attributes via record, children via args or closure. Lists from `each` are
automatically joined. Plain strings are auto-escaped for XSS protection;
`{__html: "<b>trusted</b>"}` bypasses escaping for pre-sanitized content.

`style` accepts a record; values can be lists for comma-separated CSS (e.g.
`font-family`): `{style: {font-family: [Arial sans-serif] padding: 10px}}`

`class` accepts a list: `{class: [card active]}`

[Boolean attributes](https://developer.mozilla.org/en-US/docs/Glossary/Boolean/HTML):
`true` renders the attribute, `false` omits it:

```nushell
INPUT {type: "checkbox" checked: true disabled: false}
# <input type="checkbox" checked>
```

**Web Components:**

`ICONIFY` renders [Iconify](https://iconify.design) icon web components.
`SCRIPT-ICONIFY` loads the Iconify runtime:

```nushell
HEAD (SCRIPT-ICONIFY)
BODY (ICONIFY "lucide:sun")
# <iconify-icon icon="lucide:sun"></iconify-icon>

ICONIFY "lucide:copy" {width: "16" height: "16"}
# <iconify-icon icon="lucide:copy" width="16" height="16"></iconify-icon>
```

**Jinja2 Template DSL**

For hot paths, `_var`, `_for`, and `_if` generate Jinja2 syntax that can be
compiled once and rendered repeatedly (~200x faster than the runtime DSL):

```nushell
_var "user.name"                              # {{ user.name }}
_for {item: items} (LI (_var "item"))         # {% for item in items %}...{% endfor %}
_if "show" (DIV "content")                    # {% if show %}...{% endif %}
```

```nushell
let tpl = .mj compile --inline (UL (_for {item: items} (LI (_var "item"))))
{items: [a b c]} | .mj render $tpl
# <ul><li>a</li><li>b</li><li>c</li></ul>
```

### Datastar SDK

Generate [Datastar](https://data-star.dev) SSE events for hypermedia
interactions. Follows the
[SDK ADR](https://github.com/starfederation/datastar/blob/develop/sdk/ADR.md).

Use `--datastar` to serve the embedded JS bundle at `$DATASTAR_JS_PATH`
(`/datastar@1.0.5.js`) with immutable cache headers:

```bash
$ http-nu --datastar :3001 ./serve.nu
```

```nushell
use http-nu/datastar *
use http-nu/html *

{|req|
  HTML (
    HEAD (
      # these are equivalent:
      SCRIPT {type: "module" src: $DATASTAR_JS_PATH}
      SCRIPT-DATASTAR
    )
  ) (
    BODY (
      DIV {"data-signals": "{count: 0}"} (
        SPAN {"data-text": "$count"} "0"
      ) (
        BUTTON {"data-on:click": "$count++"} "+1"
      )
    )
  )
}
```

For pages that use [Rocket](https://data-star.dev/reference/rocket) web
components, use `--datastar-rocket` instead. It serves the bundle that carries
Datastar and Rocket together at `$DATASTAR_ROCKET_JS_PATH`
(`/datastar-rocket@1.0.5.js`); load it with `SCRIPT-DATASTAR-ROCKET`, first in
the head. That also writes an import map naming the bundle `datastar`, so a
component shipped as its own module can `import { rocket } from "datastar"` and
share the page's copy. The two flags are mutually exclusive: the Rocket bundle
includes all of Datastar, and a page that loads both runs two copies over the
same DOM.

```bash
$ http-nu --datastar-rocket :3001 ./serve.nu
```

Commands return records that pipe to `to sse` for streaming output.

```nushell
use http-nu/datastar *
use http-nu/html *

{|req|
  # Parse signals from request (GET query param or POST body)
  let signals = from datastar-signals $req

  [
    # Update DOM
    (DIV {id: "notifications" class: "alert"} "Profile updated!"
    | to datastar-patch-elements)

    # Or target by selector
    (DIV {class: "alert"} "Profile updated!"
    | to datastar-patch-elements --selector "#notifications")

    # Update signals
    ({count: ($signals.count + 1)} | to datastar-patch-signals)

    # Execute script
    ("console.log('updated')" | to datastar-execute-script)
  ]
  | to sse
}
```

**Commands:**

```nushell
to datastar-patch-elements [
  --selector: string           # CSS selector (omit if element has ID)
  --mode: string               # outer, inner, replace, prepend, append, before, after, remove (default: outer)
  --namespace: string          # Content namespace: html (default) or svg
  --use-view-transition        # Enable CSS View Transitions API
  --id: string                 # SSE event ID for replay
  --retry-duration: int        # Reconnection delay in ms
]: string -> record

to datastar-patch-signals [
  --only-if-missing            # Only set signals not present on client
  --id: string
  --retry-duration: int
]: record -> record

to datastar-execute-script [
  --auto-remove: bool          # Remove <script> after execution (default: true)
  --attributes: record         # HTML attributes for <script> tag
  --id: string
  --retry-duration: int
]: string -> record

to datastar-redirect []: string -> record  # "/url" | to datastar-redirect

from datastar-signals [req: record]: string -> record  # $in | from datastar-signals $req
```

### Responses

`response set` sets a response's status and headers in one step:

```nushell
use http-nu/http *

{|req|
  "Not Found" | response set {status: 404}
}
```

It takes the same record as `http.response`. Anything set earlier stays:

- A new status replaces the old one.
- A new header replaces one with the same name, whatever its case.
- New `Set-Cookie` values are added to the ones already there, as `cookie set`
  does.
- The content type from `to json`, `to yaml` or `metadata set --content-type`
  stays.

So it works before or after `cookie set`:

```nushell
"Created" | cookie set "session" $id | response set {status: 201}
```

The long form, `metadata set { merge {'http.response': {status: 201}} }`, drops
the cookie here, because `merge` puts in a whole new `http.response`.

`response redirect` sends the browser to another address. It sets the `location`
header, and the status to 302 unless `--status` gives another:

```nushell
response redirect "/login"
response redirect "/" --status 303  # after a form post
response redirect "/new-home" --status 301  # the page has moved for good
```

A redirect sends no body, so the value piped in is dropped. At the start of a
handler the input is the request's body, so a posted form is never sent back. A
cookie set before it stays, so signing in can set the session and redirect in
one line:

```nushell
{|req|
  cookie set "session" $id | response redirect "/"
}
```

### Cookies

Set and parse HTTP cookies with secure defaults.

```nushell
use http-nu/http *

{|req|
  # Parse cookies from request
  let cookies = $req | cookie parse
  # {session: "abc123", theme: "dark"}

  # Set cookies on response (chainable, accumulates Set-Cookie headers)
  "OK" | cookie set "session" $id --max-age 86400
       | cookie set "theme" "dark" --no-httponly
       | cookie delete "old_token"
}
```

**Defaults (secure by default, opt out explicitly):**

| Attribute  | Default | Override               |
| ---------- | ------- | ---------------------- |
| `Path`     | `/`     | `--path`               |
| `HttpOnly` | yes     | `--no-httponly`        |
| `SameSite` | `Lax`   | `--same-site Strict`   |
| `Secure`   | yes     | `--no-secure`, `--dev` |
| `Max-Age`  | session | `--max-age <seconds>`  |
| `Domain`   | none    | `--domain`             |

Use `--dev` to omit the `Secure` flag for local HTTP development:

```bash
$ http-nu --dev :3001 ./serve.nu
```

**Commands:**

```nushell
cookie parse []: record -> record  # $req | cookie parse

cookie set [
  name: string
  value: string
  --max-age: int              # Cookie lifetime in seconds
  --path: string              # Default: "/"
  --domain: string
  --no-httponly               # Allow JavaScript access
  --no-secure                 # Omit Secure flag even in prod
  --same-site: string         # Lax (default), Strict, or None
]: any -> any

cookie delete [
  name: string
  --path: string              # Must match original (default: "/")
  --domain: string            # Must match original
]: any -> any
```

### Documentation sites

`docs serve` serves Markdown as a documentation site. Keep the docs as one
README, however long, or as a folder of Markdown files.

**One README:** `docs split` makes the pages from it.

```nushell
use http-nu/router *
use http-nu/docs *

let pages = open --raw README.md | docs split --files https://github.com/me/tool/blob/main

{|req|
  dispatch $req [
    (mount "/docs" {|req| docs serve $req {name: "Tool" pages: $pages}})
  ]
}
```

Each second-level heading starts a new page, so `## TLS Support` becomes a page
titled "TLS Support", at `/docs/tls-support`. Links between sections, such as
`[TLS Support](#tls-support)`, are changed to go to the new pages. Links to
files, such as `[License](LICENSE)`, go to the address in `--files`.

**A folder of Markdown files:** `docs load` makes a page from each file. Each
file starts with a `# Title`.

```nushell
let pages = docs load docs/
```

`docs/guides/tls.md` becomes a page at `/docs/guides/tls`. An `index.md` or
`README.md` is the page for its folder. Links between the files, such as
`[TLS](guides/tls.md)`, are changed to go to the pages.

Or list the pages, to set their addresses, their order and their headings in the
sidebar. The title is then set in the list, and left out of the file.

```nushell
let pages = [
  {section: "Start" path: "install" title: "Install" body: (open --raw docs/install.md)}
  {section: "Guides" path: "guides/tls" title: "TLS" body: (open --raw docs/tls.md)}
]
```

Either way, `/docs` is a list of the pages. Each page has a sidebar, a list of
its own headings when the window is wide, and a copy button on each block of
code. Run http-nu with `--datastar` to add a search box.

A page can have these fields:

- `path`: its address, after `/docs/`.
- `title`: its name.
- `body`: Markdown, or HTML as `{__html: ...}`. It can also be a closure that
  returns either one. The closure runs on every request.
- `section`: the sidebar heading to list it under. Optional.
- `description`: a line shown under its title in the list of pages. Optional.

The colours, fonts and text sizes are [Stellar CSS](https://data-star.dev/pro)
tokens, with sample values in [tokens.css](src/stdlib/docs/tokens.css). To set
your own, add `css` to the site's record. It goes after the built-in stylesheet,
so it can change the layout too:

```nushell
docs serve $req {name: "Tool" pages: $pages css: (open --raw site.css)}
```

```css
:root {
  --neutral-1: #0077b6; /* the page */
  --neutral-3: #2b7fc7; /* raised parts, such as the page you're on in the sidebar */
  --neutral-4: #4587d8; /* lines */
  --neutral-7: #fff; /* quieter text */
  --neutral-12: #fff; /* text */
  --primary-8: #fff; /* links, and code in a sentence */
}
```

Write the values by hand, or make them with Stellar CSS, which is part of
Datastar Pro.

To replace the built-in HTML, add `layout`, a closure that gets the page and
returns the whole document:

```nushell
docs serve $req {
  name: "Tool"
  pages: $pages
  layout: {|p|
    HTML (HEAD (TITLE $p.title)) (BODY $p.search (NAV $p.nav) (MAIN (H1 $p.title) $p.body))
  }
}
```

**Commands:**

```nushell
docs serve [
  req: record
  site: record                # {name, pages, links?, css?, layout?}
]: any -> any
# links:  table<label, href>, shown in the bar at the top
# layout: {|p| ...}, where p is {title, path, description, body, headings, nav,
#         search}. path is "" for the list of pages, and null when there is no
#         such page. search is null without --datastar.

docs split [
  --level: int                # The heading level that starts a page. Default: 2
  --base: string              # Added before links to other pages
  --files: string             # Added before links to files
]: string -> table<path, title, description, body>

docs load [
  folder: path
  --base: string              # Added before links to other pages
  --files: string             # Added before links to other files
]: nothing -> table<path, title, description, body>

docs render []: record -> record<body, headings>  # one page's HTML and headings
```

## Extending & eval

The eval subcommand, editor support, plugins, module paths, evaluating user
scripts, and releases.

### Eval Subcommand

Test http-nu commands without running a server.

```bash
# From command line
$ http-nu eval -c '1 + 2'
3

# From file
$ http-nu eval script.nu

# From stdin
$ echo '1 + 2' | http-nu eval -
3

# Test .mj commands
$ http-nu eval -c '.mj compile --inline "Hello, {{ name }}" | describe'
CompiledTemplate
```

#### Unit Testing Endpoints

`source` loads a handler script and returns the closure. `do` invokes it with a
request record. `assert` checks the response.

```nushell
# test.nu
use std/assert

const script_dir = path self | path dirname

let handler = source ($script_dir | path join serve.nu)
let response = do $handler {method: GET, path: "/", headers: {}}
assert ($response | str contains "<h1>State in the Right Place</h1>")
```

```bash
$ http-nu eval test.nu
```

See [`examples/tao/test.nu`](examples/tao/test.nu).

### Editor Support

An editor checking a script with `nu --lsp` doesn't know http-nu's embedded
modules or its commands, so `use http-nu/html *` shows "Module not found" and
`from datastar-signals` an extra argument. `http-nu --lsp` runs the same
language server with them loaded, and takes `--plugin` and `-I` as a server
does. The store's commands (`.cat`, `.append` and the rest) need a store, so
they aren't loaded.

Helix, in `languages.toml`:

```toml
[language-server.http-nu]
command = "http-nu"
args = ["--lsp"]

[[language]]
name = "nu"
language-servers = ["http-nu"]
```

In VS Code, the Nushell extension's `nushellExecutablePath` setting picks the
language server's binary, but its terminal and debugger use the same setting.

### Plugins

Load Nushell plugins to extend available commands.

```bash
$ http-nu --plugin ~/.cargo/bin/nu_plugin_inc :3001 '{|req| 5 | inc}'
$ curl -s localhost:3001
6
```

Multiple plugins:

```bash
$ http-nu --plugin ~/.cargo/bin/nu_plugin_inc --plugin ~/.cargo/bin/nu_plugin_query :3001 '{|req| ...}'
```

Works with eval:

```bash
$ http-nu --plugin ~/.cargo/bin/nu_plugin_inc eval -c '1 | inc'
2
```

Nushell's plugin management commands (`plugin list`, `plugin stop`,
`plugin use`, `plugin add`, `plugin rm`) are available. `plugin list --engine`
shows the plugins loaded with `--plugin`, including the process id when running:

```bash
$ http-nu --plugin ~/.cargo/bin/nu_plugin_inc eval -c 'plugin list --engine | select name status pid'
```

### Module Paths

Make module paths available with `-I` / `--include-path`:

```bash
$ http-nu -I ./lib -I ./vendor :3001 '{|req| use mymod.nu; ...}'
```

### Runtime Constants

The `$HTTP_NU` const is available in all scripts and reflects the CLI options
the server was started with:

```nushell
$HTTP_NU
# => {dev: false, datastar: true, datastar_rocket: false, watch: false, store: "./store", topic: null, expose: null, tls: null, services: false}

$HTTP_NU.store != null  # check if store is available
$HTTP_NU.dev            # true when --dev was passed
```

### Evaluating User-Submitted Scripts

The `.run` command parses, compiles, and evaluates a nushell script string. Use
it to build web UIs that let users submit and run arbitrary commands -- an
in-browser REPL, for example. Pipeline input is forwarded to the script.

```nushell
"hello" | .run 'str uppercase'            # => HELLO
[1 2 3] | .run 'math sum'                # => 6
```

Parse, compile, and runtime errors surface as distinct error types with source
excerpts pointing at the offending span. Each call runs against a clone of the
engine state, so any `def`, `let`, or `use` lives only for the call's duration;
the caller's bindings and environment are also hidden from the script.

> [!WARNING]
> The submitted script has full access to whatever the http-nu process can do --
> files, network, the embedded store. Only expose `.run` on localhost or in
> trusted environments.

### Building and Releases

This project uses [Dagger](https://dagger.io) for cross-platform containerized
builds that run identically locally and in CI. This means you can test builds on
your machine before pushing tags to trigger releases.

#### Available Build Targets

- **Windows** (`windows-build`)
- **macOS ARM64** (`darwin-build`)
- **Linux ARM64** (`linux-arm-64-build`)
- **Linux AMD64** (`linux-amd-64-build`)

#### Examples

Build a Windows binary locally:

```bash
dagger call windows-build --src upload --src "." export --path ./dist/
```

Get a throwaway terminal inside the Windows builder for debugging:

```bash
dagger call windows-env --src upload --src "." terminal
```

**Note:** Requires Docker and the [Dagger CLI](https://docs.dagger.io/install).
The `upload` function filters files to avoid uploading everything in your local
directory.

#### GitHub Releases

The GitHub workflow automatically builds all platforms and creates releases when
you push a version tag (e.g., `v1.0.0`). Development tags containing `-dev.` are
marked as prereleases.

### History

If you prefer POSIX to [Nushell](https://www.nushell.sh), this project has a
cousin called [http-sh](https://github.com/cablehead/http-sh).
