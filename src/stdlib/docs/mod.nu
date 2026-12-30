# Serve Markdown as a documentation site
#
# Keep the docs as one README, however long, which `docs split` splits into
# pages, or as a folder of Markdown files, which `docs load` loads as one page
# each.
#
# A page is a record with these fields:
#
# - path: its address on the site, such as "install" or "guides/tls"
# - title: its name
# - body: Markdown, HTML as {__html: ...}, or a closure that returns either one
# - section: the sidebar heading to list it under (optional)
# - description: a line shown under its title in the list of pages, and given to
#   search engines (optional)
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
use http-nu/datastar *
use http-nu/html [P]
use files.nu [TOKENS STYLE PAGE NAV SEARCH LIST]

# The words of some HTML.
def text-of []: string -> string {
  str replace -ra '<[^>]*>' ''
  | str replace -a '&lt;' '<' | str replace -a '&gt;' '>' | str replace -a '&quot;' '"'
  | str replace -a '&#39;' "'" | str replace -a '&#x27;' "'" | str replace -a '&amp;' '&'
}

# The ids GitHub gives a list of headings: a repeated one gets -1, -2.
def ids []: list<string> -> list<string> {
  each { str lowercase | str replace -ra '[^\p{L}\p{M}\p{N}\p{Pc} -]' '' | str replace -a ' ' '-' }
  | reduce --fold [] {|id, seen| $seen | append {id: $id n: ($seen | where id == $id | length)} }
  | each {|h| if $h.n == 0 { $h.id } else { $"($h.id)-($h.n)" } }
}

# A page's body as a table of its sections: each heading, and the HTML after it
# up to the next one. The first row is what comes before any heading, at level 0.
def sections []: any -> table<level: int, id: string, title: string, html: string, rest: string> {
  let body = if ($in | describe) == closure { do $in } else { $in }
  let html = if ($body | describe) == string { $body | .md | get __html } else { $body.__html }
  let found = $html | split row -r '(?=<h[1-6][ >])'
    | parse -r '(?s)^(?:<h(?<level>\d)(?<attrs>[^>]*)>(?<html>.*?)</h\d>)?(?<rest>.*)$'
    | default 0 level | default "" attrs html
    | into int level
    | insert title {|s| $s.html | text-of | str trim }
  $found | merge ($found.title | ids | wrap id) | each {|s|
    $s | update id ($s.attrs | parse -r ' id="(?<id>[^"]*)"' | get -o id.0 | default $s.id)
  }
}

# Sections back to HTML. Each heading gets its id, and links to itself unless it
# has a link already.
def join-sections []: table -> string {
  each {|s|
    if $s.level == 0 { return $s.rest }
    let attrs = if $s.attrs =~ ' id="' { $s.attrs } else { $" id=\"($s.id)\"($s.attrs)" }
    let inner = if $s.html =~ '<a[ >]' { $s.html } else { $"<a href=\"#($s.id)\">($s.html)</a>" }
    $"<h($s.level)($attrs)>($inner)</h($s.level)>($s.rest)"
  } | str join
}

# Split a Markdown document into pages, one for each heading at --level
#
# Text before the first of those headings is left out. Headings inside a page
# are moved up, so that they start at level 2. A page's description lists them.
#
# Links between sections, such as `[TLS](#tls)`, are changed to go to the page
# the section is on. Links inside code are left alone.
@example "a page for each second-level heading" {
  "# Tool\n\n## Install\n\nThen see [Use](#use).\n\n## Use\n\nRun it.\n" | docs split | select path title body
} --result [
  {path: "install" title: "Install" body: {__html: "\n<p>Then see <a href=\"use\">Use</a>.</p>\n"}}
  {path: "use" title: "Use" body: {__html: "\n<p>Run it.</p>\n"}}
]
export def "docs split" [
  --level: int = 2 # The heading level that starts a page
  --base: string = "" # Added before links to other pages, for pages shown outside `docs serve`
  --files: string = "" # Added before links to files, such as https://github.com/me/repo/blob/main
]: string -> table<path: string, title: string, description: string, body: record> {
  let pages = $in | sections
    | split list --split before {|s| $s.level in 1..$level }
    | where {|p| $p.0?.level? == $level }
    | each {|p| {path: $p.0.id top: $p.0 inside: ($p | skip 1)} }
  let links = $pages | each {|p|
    [{page: $p.path id: $p.path to: $p.path}] ++ ($p.inside | each {|s| {page: $p.path id: $s.id to: $"($p.path)#($s.id)"} })
  } | flatten

  $pages | each {|p|
    let html = $p.top.rest + ($p.inside | update level {|s| $s.level - $level + 1 } | join-sections)
    let html = if $files == "" { $html } else {
      $html | str replace -ra '(?i)(<a href=")(?![a-z][a-z0-9+.-]*:|[/#])' $"${1}($files)/"
    }
    # a link to a section of this page is right as it is
    let away = $links | where {|l| $l.page != $p.path or $l.id == $p.path }
    {
      path: $p.path
      title: $p.top.title
      description: ($p.inside | where level == $level + 1 | get title | str join " \u{b7} ")
      body: {__html: ($away | reduce --fold $html {|l, html| $html | str replace -a $'<a href="#($l.id)"' $'<a href="($base)($l.to)"' })}
    }
  }
}

# Load a folder of Markdown files, one page for each file
#
# A page's path is its file's, without the .md, and its title is the file's
# `# Title`. Files in subfolders are loaded too, and an index.md or README.md is
# the page for its folder. The pages are in the order of their files' names.
#
# Links between the files, such as `[TLS](guides/tls.md#keys)`, are changed to go
# to the pages.
export def "docs load" [
  folder: path # The folder to load
  --base: string = "" # Added before links to other pages, for pages shown outside `docs serve`
  --files: string = "" # Added before links to other files, such as https://github.com/me/repo/blob/main/docs
]: nothing -> table<path: string, title: string, description: string, body: record> {
  let root = $folder | path expand
  let found = glob ($root | path join "**/*.md") | each { path relative-to $root } | sort
  let paths = $found | reduce --fold {} {|file, paths|
    let path = $file | str replace -r '\.md$' '' | str replace -r '(^|/)(index|README)$' ''
    $paths | insert $file (if $path == "" { "index" } else { $path })
  }
  $found | each {|file|
    let page = open --raw ($root | path join $file) | docs split --level 1 | get -o 0
    if $page == null { error make {msg: $"($file) has no title: start it with a line such as # Install"} }
    let path = $paths | get $file
    # a browser reads a link from the page's folder, so go up out of it first
    let up = if $base != "" { $base } else { $path | split row "/" | skip 1 | each { "../" } | str join }
    let html = $page.body.__html | split row -r '(?=<a href=")' | each {|part|
      let link = $part | parse -r '(?s)^<a href="(?<file>[^"#]+)(?<rest>.*)$' | get -o 0
      if $link == null or $link.file =~ '^(?i)([a-z][a-z0-9+.-]*:|/)' { return $part }
      let to = $root | path join ($file | path dirname) ($link.file | url decode) | path expand --no-symlink
      let to = try { $to | path relative-to $root } catch { null }
      if $to != null and $to in $paths { return $'<a href="($up)($paths | get $to)($link.rest)' }
      if $files == "" or $to == null { return $part }
      $'<a href="($files)/($to)($link.rest)'
    } | str join
    $page | update path $path | update body {__html: $html}
  }
}

# Turn a page's body into HTML, and list its headings
#
# Each heading links to itself. Its id is the one GitHub would give it, unless
# it has one already. In the list, `title` is a heading's text, and `html` is
# its HTML without links.
@example "a heading's id" {
  {body: "## Set up"} | docs render | get headings
} --result [{level: 2 id: "set-up" title: "Set up" html: "Set up"}]
export def "docs render" []: record -> record<body: record, headings: table> {
  let sections = $in.body | sections
  {
    body: {__html: ($sections | join-sections)}
    headings: ($sections | where level > 0 | select level id title html | update html { str replace -ra '</?a\b[^>]*>' '' })
  }
}

# The pages as a list of links, with the headings of the page that is open.
def nav [base: string pages: table current: string headings: table]: nothing -> record {
  let top = $headings | get level | append 7 | math min
  let sections = $pages | get -o section | uniq | each {|s| {name: $s pages: ($pages | where section? == $s | select path title)} }
  {__html: ({base: $base sections: $sections current: $current headings: ($headings | where level == $top)} | .mj --inline $NAV)}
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

# The sections that have all the words, those with them in a title first.
def find-in [pages: table q: string]: nothing -> table {
  let words = $q | str lowercase | split row -r '\s+' | where $it != ""
  let has = {|text| let text = $text | str lowercase; $words | where {|w| $text | str contains $w } }
  $pages | each {|p| $p.body | sections | each {|s|
    let text = $s.rest | spaced | text-of | str replace -ra '\s+' ' ' | str trim
    let title = if $s.level == 0 { $p.title } else { $"($p.title): ($s.title)" }
    {path: $p.path id: $s.id level: $s.level own: $s.title title: $title text: $text}
  } } | flatten
  # the page's title alone finds the page, not each section of it
  | where {|s| (do $has $"($s.title) ($s.text)") == $words and ($s.level == 0 or (do $has $"($s.own) ($s.text)") != []) }
  | sort-by {|s| (do $has $s.title) != $words }
  | update text {|s|
    let at = do $has $s.text | each {|w| $s.text | str lowercase | str index-of $w } | append 0 | first
    let text = if $at < 60 { $s.text } else { $"...($s.text | str substring ($at - 50).. | str replace -r '^\S* ' '')" }
    if ($text | str length) > 180 { $"($text | str substring --grapheme-clusters 0..170 | str replace -r ' \S*$' '')..." } else { $text }
  }
}

# What a search finds, as HTML.
def results [base: string pages: table q: string]: nothing -> string {
  if ($q | str trim) == "" { return "" }
  let found = find-in $pages $q | first 20 | insert to {|r| if $r.level == 0 { $r.path } else { $"($r.path)#($r.id)" } }
  if ($found | is-empty) { return (P $"Nothing here has all of: ($q)").__html }
  {base: $base items: $found} | .mj --inline $LIST
}

# The search box, which needs Datastar.
def search-box [base: string]: nothing -> any {
  let script = if $HTTP_NU.datastar { $DATASTAR_JS_PATH } else if $HTTP_NU.datastar_rocket { $DATASTAR_ROCKET_JS_PATH } else { return null }
  {__html: ({base: $base script: $script} | .mj --inline $SEARCH)}
}

# The built-in page.
def layout [base: string site: record page: record]: nothing -> record {
  let html = {|v| $v | get -o __html | default "" }
  let css = $TOKENS + $STYLE + ($site.css? | default "")
  {__html: ($page | merge {
    base: $base name: $site.name links: ($site.links? | default []) css: $css
    nav: $page.nav.__html search: (do $html $page.search) body: (do $html $page.body)
  } | .mj --inline $PAGE)}
}

# Serve a documentation site
#
# "/" is a list of the pages, and "/<path>" is a page. Any other path is a 404.
# Use `mount` to serve the site under a prefix.
#
# With `http-nu --datastar`, each page has a search box. It lists the sections
# that have all the words typed, in their title, text or code. Without it, the
# site has no search, and works without JavaScript.
#
# The site is a record with these fields:
#
# - name: the site's name
# - pages: the pages, as described at the top of this module
# - links: a table of label and href, shown in the bar at the top (optional)
# - css: CSS to add after the built-in stylesheet (optional)
# - layout: a closure that replaces the built-in HTML (optional). It gets a
#   record of title, path, description, body, headings, nav, prev, next and
#   search. path is "" for the list of pages, and null when there is no such
#   page. search is the search box, and null without --datastar.
export def "docs serve" [
  req: record # The request
  site: record # name, pages, and optionally links, css and layout
]: any -> any {
  let pages = $site.pages
  let path = $req.path | str trim -c '/'
  let base = $req | href "/"
  if $path == "" and $req.query?.datastar? != null {
    let q = "" | from datastar-signals {method: "GET" query: $req.query} | get -o docsSearch | default ""
    return (results $base $pages $q | to datastar-patch-elements --selector "#docs-results" --mode inner | to sse)
  }
  let at = $pages | enumerate | where item.path == $path | get -o 0.index
  let blank = {title: $site.name path: "" description: "" headings: [] prev: null next: null search: (search-box $base)}

  let page = if $path == "" {
    $blank | merge {body: {__html: ({base: $base class: "docs-cards" items: ($pages | each {|p| {to: $p.path title: $p.title text: $p.description?} })} | .mj --inline $LIST)}}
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
  let page = $page | insert nav (nav $base $pages $path $page.headings)
  let html = if $site.layout? == null { layout $base $site $page } else { do $site.layout $page }
  if $page.path == null {
    $html | metadata set { merge {'http.response': {status: 404}} }
  } else {
    $html
  }
}
