#!/usr/bin/env nu

# Times the same pages on each server given, in turns, on this machine. A
# server is an http-nu binary, go, or flask, which gunicorn runs.
#
#   nu benchmarks/run.nu target/release/http-nu go flask
#   nu benchmarks/run.nu ../main/target/release/http-nu target/release/http-nu

const HERE = path self | path dirname
const FORM = '{"name": "ellie", "age": 7}'
const PAGES = [
  [page path];
  [hello /hello]
  ["12 B file" /12b.txt]
  ["27 KB file" /27kb.txt]
  ["1 MB file" /1mb.txt]
  ["JSON form" /form]
  ["100 records" /records]
  ["100-row table" /table]
]

def main [
  ...servers: string # http-nu binaries, go and flask
  --connections (-c): int = 50
  --time (-t): duration = 3sec # for each page, each round
  --rounds (-r): int = 3 # the result is the median round
  --live (-l): int = 100 # pages open at once, for the live updates; macOS takes 128 new ones at a time
] {
  let files = mktemp -d
  for f in [[name size]; ["12b" 12] ["27kb" 27000] ["1mb" 1000000]] { random chars --length $f.size | save $"($files)/($f.name).txt" }
  let running = $servers | enumerate | each {|s| start $s.item (3300 + $s.index) $files }
  try {
    $running | each { ready $in } | ignore
    same $running
    1..$rounds | each {|n|
      # every other round goes the other way, so no server is always first
      let turn = if $n mod 2 == 0 { $running | reverse } else { $running }
      $PAGES | each {|p| $turn | each {|s| time-page $s $p $connections $time } } | flatten
      | append ($turn | each {|s| time-live $s $live })
    } | flatten | group-by page server --to-table
    | each {|g| {page: $g.page server: $g.server ...($g.items | reject page server | math median)} }
  } finally { stop $running $files }
}

def start [server: string, port: int, files: string]: nothing -> record {
  let address = $"127.0.0.1:($port)"
  let command = match $server {
    # a worker for each core, with threads enough for the live updates
    flask => [gunicorn --chdir $HERE --workers (sys cpu | length) --threads 50 --bind $address "app:app"]
    go => { go build -o $"($files)/go-server" ($HERE | path join server.go); [$"($files)/go-server" $address] }
    _ => [($server | path expand) $address ($HERE | path join serve.nu)]
  }
  let job = job spawn { with-env {BENCH_FILES: $files} { ^($command | first) ...($command | skip 1) o+e> $"($files)/($port).log" } }
  {server: $server port: $port job: $job log: $"($files)/($port).log"}
}

def stop [running: list, files: string] {
  $running | each { job kill $in.job } | ignore
  rm -r $files
}

def ready [s: record] {
  for _ in 1..100 { if (try { fetch $s /hello } catch { "" }) == hello { return }; sleep 100ms }
  error make {msg: $"($s.server) didn't start: (open --raw $s.log)"}
}

def fetch [s: record, path: string]: nothing -> any {
  let url = $"http://127.0.0.1:($s.port)($path)"
  if $path == /form { http post --raw --content-type application/json $url $FORM } else { http get --raw $url }
}

# Every server answers every page alike, or their times say nothing.
def same [running: list] {
  for p in ($PAGES | append {page: live path: /live}) {
    let answers = $running | each {|s| fetch $s $p.path | into string | if $p.path in [/form /records] { from json } else { str trim } }
    if ($answers | any {|a| $a != $answers.0 }) { error make {msg: $"the servers answer ($p.path) differently"} }
  }
}

def load [args: list<string>]: nothing -> record {
  let r = oha --no-tui --output-format json --disable-compression ...$args | from json
  let bad = $r.statusCodeDistribution | reject -o "200" | values | append 0 | math sum
  if $bad > 0 or ($r.errorDistribution | reject -o "aborted due to deadline" | is-not-empty) { error make {msg: $"a request failed: ($r.errorDistribution) ($r.statusCodeDistribution)"} }
  $r
}

def time-page [s: record, p: record, connections: int, time: duration]: nothing -> record {
  let form = if $p.path == /form { [-m POST -T application/json -d $FORM] } else { [] }
  let before = cpu $s
  let r = load [-z $"($time / 1ms | into int)ms" -c $"($connections)" ...$form $"http://127.0.0.1:($s.port)($p.path)"]
  let count = $r.statusCodeDistribution | values | math sum
  {server: $s.server page: $p.page per_second: ($r.summary.requestsPerSec | math round) p99_ms: ($r.latencyPercentiles.p99 * 1000) cpu_ms: (((cpu $s) - $before) / $count)}
}

# An update every 100 ms for 2 seconds, to each page open: how late the
# slowest pages are, and the time each update takes.
def time-live [s: record, pages: int]: nothing -> record {
  let before = cpu $s
  let r = load [-n $"($pages)" -c $"($pages)" $"http://127.0.0.1:($s.port)/live"]
  {server: $s.server page: "live update" per_second: ($pages * 20 / $r.summary.total | math round) p99_ms: ($r.latencyPercentiles.p99 * 1000 - 2000) cpu_ms: (((cpu $s) - $before) / ($pages * 20))}
}

# The CPU time a server has used, its workers' too, in milliseconds.
def cpu [s: record]: nothing -> float {
  let all = ps | select pid ppid
  let main = job list | where id == $s.job | get 0.pids
  let pids = $main | append ($all | where ppid in $main | get pid)
  if $nu.os-info.name == linux {
    $pids | each {|p| open --raw $"/proc/($p)/stat" | str replace -r '^.*\) ' '' | split row " " | slice 11..12 | into int | math sum } | math sum | $in * 10.0
  } else {
    ^ps -o time= -p ($pids | str join ",") | lines | each { str trim | split row ":" | into float | reduce {|x, sum| $sum * 60 + $x } } | math sum | $in * 1000
  }
}
