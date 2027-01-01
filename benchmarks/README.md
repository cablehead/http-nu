# Benchmark

`run.nu` times the same pages on each server given, on one machine: an http-nu
binary, another http-nu to compare it with, Go or Flask.

```bash
nu benchmarks/run.nu target/release/http-nu go flask
nu benchmarks/run.nu ../main/target/release/http-nu target/release/http-nu
```

It needs [`oha`](https://github.com/hatoo/oha), [Go](https://go.dev) for `go`,
and `pip install flask gunicorn` for `flask`. The pages for http-nu are in
`serve.nu`, Go's in `server.go`, and Flask's in `app.py`. Go's use only its
standard library. http-nu and Flask draw the table from `table.html`, and Go
from the same template in its own syntax. Before it times anything, `run.nu`
checks that every server gives the same answers.

| page          | what each request does                                          |
| ------------- | --------------------------------------------------------------- |
| hello         | answers `hello`                                                 |
| files         | sends a file of 12 B, 27 KB or 1 MB                             |
| JSON form     | reads the JSON posted to it, and answers in JSON                |
| 100 records   | filters 100 records, and answers in JSON                        |
| 100-row table | draws 100 records with a template                               |
| live update   | 100 open pages each get an update every 100 ms, for two seconds |

The servers take turns on each page, for three rounds, and the result is the
median:

- `per_second`: requests answered in a second, or live updates sent
- `p99_ms`: how long the slowest 1% of requests took or, for the live updates,
  how late the slowest page got its last one
- `cpu_ms`: the processor time each request took, over all of the server's
  processes

`per_second` depends on how many cores a server takes, so `cpu_ms` is the fairer
way to compare two of them.
