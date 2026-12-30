# Run: http-nu eval tests/test_docs.nu, and again with --datastar

use std/assert
use http-nu/router *
use http-nu/docs *

# docs split: a page for each ##, and what comes before the first is left out
let pages = "# Tool

intro

## One

\u{e9} [two \u{e9}](#two) [t](#two \"title\") `[x](#two)` [f](a/b.md) [r][r] [w](https://x.y/#two) [gone](#nope)

- a [#two](#two)

| t |
|---|
| [Deep](#deep) |

```sh
# [no](#two)
```

[r]: #deep

### Deep

## Two

### Deep

#### Deeper

back to [One](#one), [first](#deep) and [second](#deep-1)
" | docs split --files https://h/r
assert equal ($pages | get path) [one two]
assert equal ($pages | get title) [One Two]
assert equal ($pages | get description) [Deep Deep]
assert equal $pages.0.body "
\u{e9} [two \u{e9}](two) [t](two \"title\") `[x](#two)` [f](https://h/r/a/b.md) [r][r] [w](https://x.y/#two) [gone](#nope)

- a [#two](two)

| t |
|---|
| [Deep](one#deep) |

```sh
# [no](#two)
```

[r]: one#deep

## Deep
"
assert equal $pages.1.body "
## Deep

### Deeper

back to [One](one), [first](one#deep) and [second](two#deep)"

# --level and --base, a heading underlined in the Markdown, and no pages at all
let deep = "# A\n\nx [B](#b)\n\nB\n===\n\n[A](#a)\n" | docs split --level 1 --base "/docs/"
assert equal $deep [
  {path: a title: A description: "" body: "\nx [B](/docs/b)\n"}
  {path: b title: B description: "" body: "\n[A](/docs/a)"}
]
assert equal ("no headings" | docs split) []

# docs render: ids as on GitHub, repeated ones numbered, a given one kept
let page = {body: "## A `b <c>` & x_y\n\n## Same\n\n## Same\n\n## [link](http://x.y)\n\n## Own {#mine}\n\n```\n## code\n```"} | docs render
assert equal $page.headings [
  {level: 2 id: "a-b-c--x_y" title: "A b <c> & x_y" html: "A <code>b &lt;c&gt;</code> &amp; x_y"}
  {level: 2 id: "same" title: "Same" html: "Same"}
  {level: 2 id: "same-1" title: "Same" html: "Same"}
  {level: 2 id: "link" title: "link" html: "link"}
  {level: 2 id: "mine" title: "Own" html: "Own"}
]
let html = $page.body.__html
assert ($html | str contains '<h2 id="same"><a href="#same">Same</a></h2>')
assert ($html | str contains '<h2 id="same-1"><a href="#same-1">Same</a></h2>')
assert ($html | str contains '<h2 id="link"><a href="http://x.y">link</a></h2>')
assert ($html | str contains '<h2 id="mine"><a href="#mine">Own</a></h2>')

# every link docs split writes finds its heading once the pages are drawn
let drawn = $pages | each {|p| $p | docs render | get headings.id | each {|id| $"($p.path)#($id)" } | append $p.path } | flatten
let links = $pages | get body | each { parse -r '\]\((?<to>(?:one|two)[^) ]*)' | get to } | flatten
assert equal ($links | where $it not-in $drawn) []

# a body can be a closure, or HTML
assert equal ({body: {|| "hi" }} | docs render | get body.__html | str trim) "<p>hi</p>"
assert equal ({body: {__html: "<h2 class=\"x\">T</h2>"}} | docs render) {
  body: {__html: "<h2 id=\"t\" class=\"x\"><a href=\"#t\">T</a></h2>"}
  headings: [{level: 2 id: "t" title: "T" html: "T"}]
}

# docs serve
let site = {
  name: "Tool"
  links: [[label href]; [GitHub "https://github.com/me/tool"]]
  pages: [
    {section: "Start" path: "install" title: "Install" description: "Get <it>" body: "Run `it`.\n\n## From source\n\nNeeds Rust and cargo."}
    {section: "Guides" path: "guides/tls" title: "TLS" body: {|| "Certificates.\n\n## `Rust` too\n\nMore." }}
    {section: "Guides" path: "guides/logs" title: "Logs" body: {__html: "<p>Plain</p><span>AA</span><span>1.5 V</span><p>a<b>b</b>c</p><pre><span>x</span><span>-y</span></pre>"}}
  ]
}
let ask = {|path, query| docs serve {path: $path mount_prefix: "/docs" query: ($query | default {})} $site }
let has = {|html, want| assert ($html.__html | str contains $want) $"missing ($want)" }

let index = do $ask "/" null
do $has $index '<a href="/docs/install"><strong>Install</strong><small>Get &lt;it&gt;</small></a>'
do $has $index '<p class="docs-section">Guides</p>'
do $has $index '<a href="https://github.com/me/tool">GitHub</a>'
do $has $index '<title>Tool</title>'

let page = do $ask "/guides/tls" null
do $has $page '<title>TLS - Tool</title>'
do $has $page '<a href="/docs/guides/tls" aria-current="page">TLS</a><ul><li><a href="#rust-too"><code>Rust</code> too</a></li></ul>'
do $has $page '<h2 id="rust-too">'
do $has $page '<a href="/docs/install" rel="prev">'
do $has $page '<a href="/docs/guides/logs" rel="next">'
assert equal ($page | metadata | get -o "http.response") null

# search answers as Datastar asks: the part of a page that has every word,
# titles first
let search = {|q| {__html: (do $ask "/" {datastar: ({docsSearch: $q} | to json -r)})} }
let found = do $search "rust"
do $has $found "data: selector #docs-results\ndata: mode inner\n"
do $has $found '<a href="/docs/guides/tls#rust-too"><strong>TLS: Rust too</strong><small>More.</small></a>'
do $has $found '<a href="/docs/install#from-source"><strong>Install: From source</strong>'
assert (($found.__html | str index-of "TLS: Rust too") < ($found.__html | str index-of "Install: From source"))
do $has (do $search "<b> nothing") 'Nothing here has all of: &lt;b&gt; nothing'
assert not ((do $search " ").__html | str contains "Nothing here")

# words in separate elements stay apart, words in one stay whole
do $has (do $search "plain") '<small>Plain AA 1.5 V abc x-y</small>'

# the search box comes with Datastar
assert equal ($index.__html | str contains "docs-search\"") $HTTP_NU.datastar

let gone = do $ask "/nope" null
do $has $gone '<h1>Not found</h1>'
assert equal (do $ask "/nope" null | metadata | get "http.response".status) 404

# a site's own layout draws the page in place of the built-in one
let own = $site | merge {layout: {|p| {__html: $"($p.path)|($p.title)|($p.prev?.path?)|($p.next?.path?)|($p.headings.id | str join ',')"} }}
assert equal (docs serve {path: "/guides/tls"} $own).__html "guides/tls|TLS|install|guides/logs|rust-too"

print "tests/test_docs.nu: all assertions passed"
