# http-nu's site: a landing page, and the docs, by http-nu/docs
#
#   http-nu --datastar :3001 www-next-gen/serve.nu

use http-nu/router *
use http-nu/docs *

const HERE = path self | path dirname
const REPO = "https://github.com/cablehead/http-nu"

let reference = open --raw ($HERE | path join ../README.md) | docs split --files $"($REPO)/blob/main"

let site = {
  name: "http-nu"
  links: [[label href]; [GitHub $REPO] [Discord "https://discord.com/invite/YNbScHBHrh"]]
  css: ([stellar.css site.css] | each {|f| open --raw ($HERE | path join assets $f) } | str join)
  pages: [
    ...($reference | insert section "Reference")
    ...(docs load ($HERE | path join how-tos) | insert section "How-tos")
    ...(docs load ($HERE | path join tutorials) | insert section "Tutorials")
  ]
}

{|req|
  dispatch $req [
    (route {method: GET path: "/"} {|req ctx| .static $HERE "landing.html" })
    (mount "/docs" {|req| docs serve $req $site })
    (route {path-matches: "/assets/:file"} {|req ctx| .static ($HERE | path join assets) $ctx.file })
  ]
}
