# The benchmark's pages on http-nu. app.py has the same ones on Flask.
const HERE = path self | path dirname

let records = 1..100 | each {|i| {id: $i name: $"item ($i)" price: ($i * 7 mod 50) stock: ($i mod 3)} }

{|req|
  match $req.path {
    "/hello" => "hello"
    "/form" => { let form = $in | from json; {hello: $form.name next: ($form.age + 1)} }
    "/records" => { {records: ($records | where stock > 0 and price < 25)} }
    "/table" => { {records: $records} | .mj ($HERE | path join table.html) }
    "/live" => { 1..20 | each {|i| sleep 100ms; {data: $"update ($i)"} } | to sse }
    _ => { .static $env.BENCH_FILES $req.path }
  }
}
