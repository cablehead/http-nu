# Response and cookie utilities for http-nu
#
# Cookies have secure defaults: HttpOnly, SameSite=Lax, Secure (unless --dev mode)

# Set the response status and headers
#
# The value piped in stays the body. Anything set earlier in the pipeline stays
# too, such as a cookie from `cookie set` or the content type from `to json`.
# A new status replaces the old one. A new header replaces one with the same
# name, whatever its case. Set-Cookie works differently. New cookies are added
# to the ones already there.
@example "set the status" {
  "Not Found" | response set {status: 404} | metadata | get "http.response"
} --result {status: 404}
@example "set a header" {
  "" | response set {status: 302 headers: {location: "/login"}} | metadata | get "http.response"
} --result {status: 302 headers: {location: "/login"}}
export def "response set" [
  r: record # The status and headers to set, the same record as http.response
]: any -> any {
  metadata set {|m|
    let resp = $m | get -o "http.response" | default {}
    # Put each new header in. An old header with the same name, in any case,
    # goes. Set-Cookie keeps the old values and adds the new ones.
    let headers = $r | get -o headers | default {} | transpose name value
    | reduce --fold ($resp | get -o headers | default {}) {|h acc|
      let key = $h.name | str lowercase
      let same = $acc | columns | where {|c| ($c | str lowercase) == $key }
      let rest = $same | reduce --fold $acc {|c out| $out | reject $c }
      if $key == "set-cookie" {
        let before = $same | each {|c| $acc | get $c } | flatten
        $rest | insert ($same | get -o 0 | default $h.name) ($before | append $h.value | flatten)
      } else {
        $rest | insert $h.name $h.value
      }
    }
    let merged = $resp | merge ($r | reject -o headers)
    let merged = if ($headers | is-empty) { $merged } else { $merged | upsert headers $headers }
    $m | upsert "http.response" $merged
  }
}

# Send the browser to another address
#
# Sets the location header, and the status to 302 unless --status gives another.
# A redirect sends no body, so the value piped in is dropped. At the start of
# a handler the input is the request's body, which would otherwise go back to
# the browser. Anything set earlier stays, such as a cookie from `cookie set`.
@example "send the browser to the login page" {
  "" | response redirect "/login" | metadata | get "http.response"
} --result {status: 302 headers: {location: "/login"}}
@example "after a form post, send the browser to a page it fetches with GET" {
  "" | response redirect "/" --status 303 | metadata | get "http.response"
} --result {status: 303 headers: {location: "/"}}
export def "response redirect" [
  location: string # Where to send the browser
  --status: int = 302 # 301 when the page has moved for good, 303 after a form post
]: any -> nothing {
  # Keep what was set earlier, and send it with no body.
  let earlier = metadata | reject -o span
  null | metadata set {|m| $m | merge $earlier } | response set {status: $status headers: {location: $location}}
}

# Parse cookies from a request record
#
# Usage: $req | cookie parse
export def "cookie parse" []: record -> record {
  $in.headers.cookie?
  | default ""
  | split row "; "
  | where $it != ""
  | each {|pair|
    let parts = $pair | split row "=" --number 2
    if ($parts | length) == 2 {
      {($parts.0 | str trim): ($parts.1 | str trim)}
    } else {
      {}
    }
  }
  | reduce --fold {} {|it acc| $acc | merge $it }
}

# Set a cookie on the response
#
# Threads the pipeline value through, accumulating Set-Cookie headers in metadata.
# Defaults: Path=/, HttpOnly, SameSite=Lax, Secure (in prod mode)
#
# Usage: "OK" | cookie set "session" "abc123" --max-age 86400 | cookie set "theme" "dark"
export def "cookie set" [
  name: string
  value: string
  --max-age: int # Cookie lifetime in seconds
  --path: string = "/" # Cookie path
  --domain: string # Cookie domain
  --no-httponly # Allow JavaScript access
  --no-secure # Omit Secure flag even in prod mode
  --same-site: string = "Lax" # SameSite policy: Lax, Strict, or None
]: any -> any {
  metadata set {|m|
    let header = ([
      $"($name)=($value)"
      $"Path=($path)"
      (if not $no_httponly { "HttpOnly" })
      (if (not $HTTP_NU.dev) and (not $no_secure) { "Secure" })
      $"SameSite=($same_site)"
      (if $max_age != null { $"Max-Age=($max_age)" })
      (if $domain != null { $"Domain=($domain)" })
    ] | compact | str join "; ")
    let resp = $m | get -o "http.response" | default {}
    let headers = $resp | get -o headers | default {}
    let cookies = $headers | get -o Set-Cookie | default [] | append $header
    $m | upsert "http.response" ($resp | upsert headers ($headers | upsert Set-Cookie $cookies))
  }
}

# Delete a cookie from the client
#
# Threads the pipeline value through, setting Max-Age=0 to expire the cookie.
# Path and domain must match the original cookie.
#
# Usage: "OK" | cookie delete "session"
export def "cookie delete" [
  name: string
  --path: string = "/" # Must match the path used when setting the cookie
  --domain: string # Must match the domain used when setting the cookie
]: any -> any {
  metadata set {|m|
    let header = ([
      $"($name)="
      $"Path=($path)"
      "Max-Age=0"
      (if $domain != null { $"Domain=($domain)" })
    ] | compact | str join "; ")
    let resp = $m | get -o "http.response" | default {}
    let headers = $resp | get -o headers | default {}
    let cookies = $headers | get -o Set-Cookie | default [] | append $header
    $m | upsert "http.response" ($resp | upsert headers ($headers | upsert Set-Cookie $cookies))
  }
}
