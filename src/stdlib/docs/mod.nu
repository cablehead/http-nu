# Documentation sites from a table of pages
#
# A page is a record. Only `path` and `title` are required next to `body`:
#
# - path: where the page is, under the docs, such as "install" or "guides/tls"
# - title: its name in the sidebar and at its top
# - body: Markdown text, HTML as {__html: ...}, or a closure that returns either
# - description: a line about it, for its card, search engines and link previews
# - section: the heading to list it under in the sidebar
#
# The table can come from anywhere: a folder of files, a store, or one README
# cut up by `docs split`.
#
# # Example
#
# ```nu
# use http-nu/router *
# use http-nu/docs *
#
# let pages = open --raw README.md | docs split
#
# {|req|
#   dispatch $req [
#     (mount "/docs" {|req| docs serve $req {name: "My project" pages: $pages}})
#   ]
# }
# ```

use http-nu/router [href]
use http-nu/html *
use http-nu/datastar *
use http-nu/http *

const CSS = r#'
:root {
  color-scheme: light dark;
  --bg: light-dark(#fff, #16181d);
  --raised: light-dark(#f4f5f7, #20232a);
  --fg: light-dark(#1f2328, #d7dae0);
  --dim: light-dark(#59636e, #9aa1ad);
  --line: light-dark(#d9dde2, #333842);
  --link: light-dark(#0a5fb4, #7db7f5);
}
* { box-sizing: border-box; }
html { scroll-padding-top: 4.5rem; }
body {
  margin: 0; background: var(--bg); color: var(--fg);
  font: 1rem/1.6 system-ui, sans-serif;
  display: grid; grid-template: auto 1fr / 17rem minmax(0, 1fr);
}
a { color: var(--link); }
header {
  grid-column: 1 / -1; position: sticky; top: 0; z-index: 1;
  display: flex; align-items: center; gap: 1rem; padding: .6rem 1.5rem;
  background: var(--bg); border-bottom: 1px solid var(--line);
}
header > a { color: inherit; text-decoration: none; }
header > a:first-child { font-weight: 700; }
header button { display: none; }
#docs-search { position: relative; margin-left: auto; }
#docs-results {
  position: absolute; top: calc(100% + .5rem); right: 0; width: min(32rem, 90vw);
  max-height: 70vh; overflow: auto; padding: .5rem; background: var(--bg);
  border: 1px solid var(--line); border-radius: 8px; box-shadow: 0 8px 24px rgb(0 0 0 / .25);
}
#docs-results:empty { display: none; }
#docs-results ul { list-style: none; margin: 0; padding: 0; }
#docs-results p { margin: .25rem .5rem; }
#docs-results a { display: flex; flex-direction: column; padding: .4rem .6rem; border-radius: 6px; color: inherit; text-decoration: none; }
#docs-results a:is(:hover, :focus) { background: var(--raised); }
input, button {
  font: inherit; color: inherit; background: var(--raised);
  border: 1px solid var(--line); border-radius: 6px; padding: .25rem .6rem;
}
#docs-nav {
  display: block; position: sticky; top: 3.4rem; align-self: start;
  width: auto; height: auto; max-height: calc(100vh - 3.4rem); overflow: auto;
  margin: 0; padding: 1.25rem 1.5rem; border: 0; background: none; color: inherit;
}
#docs-nav ul { list-style: none; margin: 0; padding: 0; }
#docs-nav ul ul { padding-left: 1rem; font-size: .9rem; }
#docs-nav a { display: block; padding: .2rem 0; color: var(--dim); text-decoration: none; }
#docs-nav a:hover, #docs-nav a[aria-current] { color: var(--fg); }
#docs-nav a[aria-current] { font-weight: 600; }
.docs-section { margin: 1.25rem 0 .25rem; font-weight: 600; }
.docs-section:first-child { margin-top: 0; }
main { max-width: 52rem; padding: 1.25rem 1.5rem 4rem; overflow-wrap: break-word; }
:is(h1, h2, h3, h4, h5, h6) { line-height: 1.25; margin: 2rem 0 .75rem; }
h1 { margin-top: 0; }
:is(h2, h3, h4, h5, h6) > a[href^="#"] { color: inherit; text-decoration: none; }
code { font: .875em/1.5 ui-monospace, monospace; background: var(--raised); border-radius: 4px; padding: .15em .35em; }
pre { overflow: auto; background: var(--raised); border-radius: 8px; padding: .9rem 1rem; }
pre code { background: none; padding: 0; }
table { display: block; overflow: auto; border-collapse: collapse; }
th, td { border: 1px solid var(--line); padding: .35rem .7rem; text-align: left; }
blockquote { margin: 1rem 0; padding: 0 1rem; border-left: 3px solid var(--line); color: var(--dim); }
img, video { max-width: 100%; }
small { color: var(--dim); }
.docs-cards { list-style: none; padding: 0; display: grid; gap: .75rem; }
.docs-cards a, .docs-pager a {
  display: flex; flex-direction: column; padding: .7rem 1rem;
  border: 1px solid var(--line); border-radius: 8px; color: inherit; text-decoration: none;
}
.docs-cards a:hover, .docs-pager a:hover { border-color: var(--link); }
.docs-pager { display: grid; grid-template-columns: 1fr 1fr; gap: .75rem; margin-top: 3rem; }
.docs-pager a[rel="next"] { text-align: right; }

@media (max-width: 50rem) {
  body { display: block; }
  header { flex-wrap: wrap; }
  header button { display: block; }
  #docs-search { order: 1; flex-basis: 100%; }
  #docs-results { left: 0; width: auto; }
  header input { width: 100%; }
  html { scroll-padding-top: 7.5rem; }
  #docs-nav { display: none; }
  #docs-nav:popover-open {
    display: block; position: fixed; inset: 0 auto 0 0; align-self: stretch; width: 19rem; max-width: 85vw;
    max-height: none; background: var(--bg); border-right: 1px solid var(--line);
  }
  #docs-nav::backdrop { background: rgb(0 0 0 / .4); }
}
'#

# The words of a Markdown node, with those of the nodes inside it.
def words []: record -> string {
  $"($in.attrs?.value? | default '')($in.children? | default [] | each { words } | str join)"
}

# A Markdown node and every node inside it.
def walk []: record -> list {
  [$in] ++ ($in.children? | default [] | each { walk } | flatten)
}

# The words of some HTML.
def text-of []: string -> string {
  str replace -ra '<[^>]*>' ''
  | str replace -a '&lt;' '<' | str replace -a '&gt;' '>' | str replace -a '&quot;' '"'
  | str replace -a '&#39;' "'" | str replace -a '&#x27;' "'" | str replace -a '&amp;' '&'
}

# The anchors GitHub gives a list of headings: a repeated one gets -1, -2.
def anchors []: list<string> -> list<string> {
  each { str trim | str lowercase | str replace -ra '[^\p{L}\p{M}\p{N}\p{Pc} -]' '' | str replace -a ' ' '-' }
  | reduce --fold {seen: {} out: []} {|slug, acc|
    let n = $acc.seen | get -o $slug | default 0
    {
      seen: ($acc.seen | upsert $slug ($n + 1))
      out: ($acc.out | append (if $n == 0 { $slug } else { $"($slug)-($n)" }))
    }
  }
  | get out
}

# Put `new` in place of a link's address. `end` is the column just past the
# link. The address is the last thing in it, so the last match is the one.
def relink [end: int old: string new: string]: string -> string {
  let line = $in
  let chars = $line | split chars
  let head = $chars | take ($end - 1) | str join
  let at = $head | str index-of --end --grapheme-clusters $old
  if $at < 0 { return $line }
  let past = $at + ($old | str length --grapheme-clusters)
  $"($chars | take $at | str join)($new)($chars | skip $past | str join)"
}

# Cut a Markdown document into pages, one for each heading at --level
#
# What comes before the first such heading is left out. Headings inside a page
# move up, so they start at level 2, under the page's title. The description
# is the headings one level down.
#
# A link to one of the document's own headings (`#tls`) goes to the page that
# heading is now on. The links are found by where they are in the Markdown, so
# a link shown as code stays as it is.
@example "one page for each ##" {
  "# Tool\n\n## Install\n\nThen see [Use](#use).\n\n## Use\n\nRun it.\n" | docs split
} --result [
  {path: "install" title: "Install" description: "" body: "\nThen see [Use](use).\n"}
  {path: "use" title: "Use" description: "" body: "\nRun it."}
]
export def "docs split" [
  --level: int = 2 # 2 makes a page of each ##
  --base: string = "" # Put before links to other pages, for pages shown outside `docs serve`
  --files: string = "" # Where links to files go, such as https://github.com/me/repo/blob/main
]: string -> table<path: string, title: string, description: string, body: string> {
  let text = $in
  let nodes = $text | from md --verbose
  let heads = $nodes | where type =~ '^h[1-6]$' | each {|n|
    {line: $n.position.start.line end: $n.position.end.line level: $n.attrs.level title: ($n | words | str trim)}
  }
  let heads = $heads | merge ($heads | get title | anchors | wrap slug)
  let pages = $heads | where level == $level | each {|p|
    let next = $heads | where line > $p.line and level <= $level | get -o 0.line
    $p | insert last ($next | default (($text | lines | length) + 1) | $in - 1)
  }

  # where each heading's link goes: its page, and its anchor there
  let goes = $pages | each {|p|
    let inside = $heads | where line > $p.line and line <= $p.last
    let ids = $inside | get title | anchors
    [{slug: $p.slug to: $"($base)($p.slug)"}] ++ ($inside | zip $ids | each {|h|
      {slug: $h.0.slug to: $"($base)($p.slug)#($h.1)"}
    })
  } | flatten

  # the links to change, last on a line first, so earlier columns stay right
  let links = $nodes | each { walk } | flatten | where type in [link definition] | each {|n|
    let url = $n.attrs.url
    let new = if ($url | str starts-with '#') {
      $goes | where slug == ($url | str substring 1..) | get -o 0.to | default $url
    } else if $files == "" or $url =~ '^([a-zA-Z][a-zA-Z0-9+.-]*:|/)' {
      $url
    } else {
      $"($files)/($url)"
    }
    {line: $n.position.end.line end: $n.position.end.column old: $url new: $new}
  } | where old != new | sort-by end --reverse
  let lines = $links | reduce --fold ($text | lines) {|l, lines|
    $lines | update ($l.line - 1) { relink $l.end $l.old $l.new }
  }
  let lines = $heads | where level > $level | reduce --fold $lines {|h, lines|
    $lines | update ($h.line - 1) { str substring ($level - 1).. }
  }

  $pages | each {|p|
    {
      path: $p.slug
      title: $p.title
      description: ($heads | where line > $p.line and line <= $p.last and level == $level + 1 | get title | str join " \u{b7} ")
      body: ($lines | skip $p.end | take ($p.last - $p.end) | str join "\n")
    }
  }
}

# Turn a page's body into HTML, and list its headings
#
# Each heading gets an id, as on GitHub, and links to itself. A heading that
# has an id keeps it. In the list, `title` is a heading's words, and `html` is
# its HTML without links, so a list of headings can keep its code and italics.
@example "a heading's id" {
  {body: "## Set up"} | docs render | get headings
} --result [{level: 2 id: "set-up" title: "Set up" html: "Set up"}]
export def "docs render" []: record -> record<body: record, headings: table> {
  let body = $in.body
  let body = if ($body | describe -d | get type) == closure { do $body } else { $body }
  let html = if ($body | describe -d | get type) == record { $body.__html } else { $body | .md | get __html }

  let found = $html | parse -r '(?s)(?<whole><h(?<level>[1-6])(?<attrs>(?: [^>]*)?)>(?<inner>.*?)</h[1-6]>)'
  if ($found | is-empty) { return {body: {__html: $html} headings: []} }
  let heads = $found | merge ($found | get inner | each { text-of } | anchors | wrap slug) | each {|h|
    let given = $h.attrs | parse -r ' id="(?<id>[^"]*)"' | get -o 0.id
    {level: ($h.level | into int) id: ($given | default $h.slug) title: ($h.inner | text-of | str trim) html: ($h.inner | str replace -ra '</?a\b[^>]*>' '') whole: $h.whole attrs: $h.attrs inner: $h.inner}
  }
  # each replaces the first match, and what it puts there no longer matches
  let html = $heads | reduce --fold $html {|h, html|
    let attrs = if $h.attrs =~ ' id="' { $h.attrs } else { $" id=\"($h.id)\"($h.attrs)" }
    let inner = if $h.inner =~ '<a[ >]' { $h.inner } else { $"<a href=\"#($h.id)\">($h.inner)</a>" }
    $html | str replace $h.whole $"<h($h.level)($attrs)>($inner)</h($h.level)>"
  }
  {body: {__html: $html} headings: ($heads | select level id title html)}
}

# The pages as a list of links, under their sections. The current page has the
# first level of its headings under it.
def nav [req: record pages: table current: string headings: table]: nothing -> record {
  let top = $headings | get level | append 7 | math min
  let item = {|p|
    let here = $p.path == $current
    let inside = if $here { $headings | where level == $top } else { [] }
    let link = A ({href: ($req | href $"/($p.path)")} | merge (if $here { {aria-current: "page"} } else { {} })) $p.title
    LI $link (if ($inside | is-empty) { "" } else {
      UL ($inside | each {|h| LI (A {href: $"#($h.id)"} {__html: $h.html}) })
    })
  }
  let sections = $pages | get -o section | uniq
  {__html: ($sections | each {|s|
    let list = UL ($pages | where section? == $s | each $item)
    if ($s | is-empty) { $list.__html } else { $"((P {class: "docs-section"} $s).__html)($list.__html)" }
  } | str join)}
}

# One card a page, for the index.
def cards [req: record pages: table]: nothing -> record {
  UL {class: "docs-cards"} ($pages | each {|p|
    LI (A {href: ($req | href $"/($p.path)")} (STRONG $p.title) (if ($p.description? | is-empty) { "" } else { SMALL $p.description }))
  })
}

# A space where one element ends and the next begins, so their words don't run
# together once the tags are gone. Highlighted code is left as it is.
def spaced []: string -> string {
  split row -r '(?=<pre)|(?<=</pre>)' | each {|part|
    if ($part | str starts-with '<pre') { $" ($part) " } else {
      $part | str replace -ra '(</[a-z0-9]+>)(?=<[a-z])' '$1 ' | str replace -ra '(?=<(?:br|p|div|ul|ol|li|dl|dt|dd|table|tr|td|th)\b)' ' '
    }
  } | str join
}

# Every part of a page, from one heading to the next, that has all the words.
def find-in [pages: table q: string]: nothing -> table {
  let words = $q | str lowercase | split row -r '\s+' | where $it != ""
  $pages | each {|p|
    let page = $p | docs render
    let parts = $page.body.__html | split row -r '(?=<h[1-6][ >])' | each {|html|
      let h = $html | parse -r '^<h[1-6][^>]* id="(?<id>[^"]*)"' | get -o 0.id
      {id: $h title: ($page.headings | where id == $h | get -o 0.title) text: ($html | str replace -r '(?s)^<h[1-6].*?</h[1-6]>' '' | spaced | text-of | str replace -ra '\s+' ' ' | str trim)}
    }
    $parts | where {|part|
      let all = $"($p.title) ($part.title) ($part.text)" | str lowercase
      # the page's title alone finds the page, not each part of it
      ($words | all {|w| $all | str contains $w }) and (
        $part.id == null or ($words | any {|w| $"($part.title) ($part.text)" | str lowercase | str contains $w })
      )
    } | each {|part|
      let at = $words | each {|w| $part.text | str lowercase | str index-of $w } | where $it >= 0 | append 0 | first
      let text = if $at < 60 { $part.text } else { $"...($part.text | str substring ($at - 50).. | str replace -r '^\S* ' '')" }
      {
        path: $p.path
        id: $part.id
        title: (if ($part.title | is-empty) { $p.title } else { $"($p.title): ($part.title)" })
        text: (if ($text | str length) > 180 { $"($text | str substring --grapheme-clusters 0..170 | str replace -r ' \S*$' '')..." } else { $text })
        later: (not ($words | all {|w| $"($p.title) ($part.title)" | str lowercase | str contains $w }))
      }
    }
  } | flatten | sort-by later | reject later
}

def results [req: record pages: table q: string]: nothing -> any {
  if ($q | str trim) == "" { return "" }
  let found = find-in $pages $q | first 20
  if ($found | is-empty) { return (P $"Nothing here has all of: ($q)") }
  UL ($found | each {|r|
    let to = if $r.id == null { $r.path } else { $"($r.path)#($r.id)" }
    LI (A {href: ($req | href $"/($to)")} (STRONG $r.title) (if $r.text != "" { SMALL $r.text }))
  })
}

# The search box, with its script. Each change asks "/" for the results and puts
# them under the box. Null without Datastar, which it runs on.
def search-box [req: record]: nothing -> any {
  let script = if $HTTP_NU.datastar { $DATASTAR_JS_PATH } else if $HTTP_NU.datastar_rocket { $DATASTAR_ROCKET_JS_PATH } else { return null }
  (SEARCH {id: "docs-search"}
    (SCRIPT {type: "module" src: $script})
    (INPUT {type: "search" placeholder: "Search" aria-label: "Search" "data-bind:docs-search": true "data-on:input__debounce.200ms": $"@get\('($req | href "/")'\)"})
    # a click on a result closes the list, as it may lead to this same page
    (DIV {id: "docs-results" "data-show": "$docsSearch" "data-on:click": "evt.target.closest('a') && ($docsSearch = '')"}))
}

# The page `docs serve` draws when the site has no layout of its own.
def layout [req: record site: record page: record]: nothing -> record {
  let link = {|p, label, rel|
    if $p == null { SPAN } else { A {href: ($req | href $"/($p.path)") rel: $rel} (SMALL $label) $p.title }
  }
  let title = if $page.path == "" and $page.title == $site.name { $site.name } else { $"($page.title) - ($site.name)" }
  let css = [
    $CSS
    $"@media \(prefers-color-scheme: light\) { pre { (.highlight theme GitHub) } }"
    $"@media \(prefers-color-scheme: dark\) { pre { (.highlight theme OneHalfDark) } }"
    ($site.css? | default "")
  ] | str join "\n"
  (HTML {lang: "en"}
    (HEAD
      (META {charset: "utf-8"})
      (META {name: "viewport" content: "width=device-width, initial-scale=1"})
      (META {name: "description" content: $page.description})
      (TITLE $title)
      (STYLE {__html: $css}))
    (BODY
      (HEADER
        (A {href: ($req | href "/")} $site.name)
        (BUTTON {type: "button" popovertarget: "docs-nav"} "Pages")
        ($page.search | default "")
        ...($site.links? | default [] | each {|l| A {href: $l.href} $l.label }))
      # on a phone this is a menu, which closes once a link in it is followed
      (NAV {id: "docs-nav" popover: "auto" aria-label: "Pages" onclick: "event.target.closest('a') && this.hidePopover()"} $page.nav)
      (MAIN
        (H1 $page.title)
        $page.body
        (NAV {class: "docs-pager" aria-label: "Previous and next"}
          (do $link $page.prev "Previous" "prev")
          (do $link $page.next "Next" "next")))))
}

# Answer a request with a page of a documentation site
#
# Put it under a `mount`, or let it be the whole site. It answers "/" with an
# index of the pages, and "/<path>" with a page. An unknown path gets a 404.
#
# Under `http-nu --datastar`, each page has a search box that lists what it
# finds as you type: every part of a page, code included, that has all the
# words. The rest works without JavaScript.
#
# The site is a record:
#
# - name: the site's name
# - pages: the table of pages, as the module's start describes
# - links: more links for the bar at the top, a table of label and href
# - css: added after the built-in stylesheet
# - layout: a closure that draws the whole page in place of the built-in one,
#   given a record of title, path ("" for the index, null when there is no such
#   page), description, body, headings, nav, prev, next and search (the search
#   box, null without --datastar)
export def "docs serve" [
  req: record # The request
  site: record # name, pages, and optionally links, css and layout
]: any -> any {
  let pages = $site.pages
  let path = $req.path | str trim -c '/'
  if $path == "" and $req.query?.datastar? != null {
    let q = "" | from datastar-signals {method: "GET" query: $req.query} | get -o docsSearch | default ""
    return (results $req $pages $q | to datastar-patch-elements --selector "#docs-results" --mode inner | to sse)
  }
  let at = $pages | enumerate | where item.path == $path | get -o 0.index
  let blank = {title: $site.name path: "" description: "" headings: [] prev: null next: null search: (search-box $req)}

  let page = if $path == "" {
    $blank | merge {body: (cards $req $pages)}
  } else if $at == null {
    $blank | merge {title: "Not found" path: null body: (P "There is no page here.")}
  } else {
    let page = $pages | get $at
    $blank | merge {
      title: $page.title
      path: $path
      description: ($page.description? | default "")
      prev: (if $at > 0 { $pages | get ($at - 1) | select path title })
      next: ($pages | get -o ($at + 1) | if $in != null { select path title })
    } | merge ($page | docs render)
  }
  let page = $page | insert nav (nav $req $pages $path $page.headings)
  let html = if $site.layout? == null { layout $req $site $page } else { do $site.layout $page }
  if $page.path == null {
    $html | metadata set { merge {'http.response': {status: 404}} }
  } else {
    $html
  }
}
