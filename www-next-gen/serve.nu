# http-nu's site: a landing page, the docs, by http-nu/docs, and the examples
#
#   http-nu --datastar :3001 www-next-gen/serve.nu

use http-nu/router *
use http-nu/docs *
use http-nu/datastar *
use http-nu/html *

# first, as it sets a HERE of its own
let examples = source ../examples/serve.nu

const HERE = path self | path dirname
const REPO = "https://github.com/cablehead/http-nu"

let links = [[label href]; [GitHub $REPO] [Discord "https://discord.gg/sGgYVKnk73"]]

let reference = open --raw ($HERE | path join ../README.md) | docs split --files $"($REPO)/blob/main"

let site = {
  name: "http-nu"
  links: $links
  css: ([stellar.css site.css] | each {|f| open --raw ($HERE | path join assets $f) } | str join)
  pages: [
    ...($reference | insert section "Reference")
    ...(docs load ($HERE | path join tutorials) | insert section "Tutorials")
  ]
}

let splash = source ($HERE | path join snippets/splash.nu)
let hello = source ($HERE | path join snippets/datastar.nu)
let code = {|file| open --raw ($HERE | path join snippets $file) | .highlight nu | get __html }

let landing = {
  about: "The surprisingly performant, Nushell-scriptable, cross.stream-powered, Datastar-ready HTTP server that fits in your back pocket"
  datastar: $DATASTAR_JS_PATH
  links: $links
  installs: [
    [name run];
    [Homebrew "brew install cablehead/tap/http-nu"]
    [Cargo "cargo install --locked http-nu"]
    [eget "eget cablehead/http-nu"]
    [Nix "nix-shell -p http-nu"]
  ]
  splash: (do $code splash.nu)
  splash_shown: (do $splash {path: "/"} | get __html)
  hello: (do $code datastar.nu)
}

{|req|
  dispatch $req [
    (route {method: GET path: "/"} {|req ctx| $landing | .mj ($HERE | path join landing.html) })
    (route {method: GET path: "/datastar-sse"} $hello)
    (mount "/docs" {|req| docs serve $req $site })
    (mount "/examples" $examples)
    (route {path: "/assets/syntax.css"} {|req ctx| .highlight theme Dracula | metadata set --content-type "text/css" })
    (route {path-matches: "/assets/:file"} {|req ctx| .static ($HERE | path join assets) $ctx.file })
  ]
}
