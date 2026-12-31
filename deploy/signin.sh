#!/bin/sh
# One client of a public ExManager, with nothing but curl, jq and openssl.
#   signin.sh add ORIGIN INVITATION-LINK TITLE   sign in by invitation, add a private matter, print the access token
#   signin.sh list ORIGIN TOKEN                  print the titles of the person's open matters
set -eu
b64() { basenc --base64url | tr -d '='; }
uri() { jq -rn --arg s "$1" '$s|@uri'; }
mcp() {  # ORIGIN TOKEN JSON: one tool call
    curl -fsS "$1/mcp" -H "Authorization: Bearer $2" -H 'Accept: application/json, text/event-stream' \
        -H 'Content-Type: application/json' -H 'MCP-Protocol-Version: 2025-11-25' -d "$3"
}
[ $# -ge 2 ] || { echo "usage: signin.sh add ORIGIN INVITATION-LINK TITLE | list ORIGIN TOKEN" >&2; exit 2; }
what=$1
origin=$2
shift 2
case "$what" in
add)
    link=$1
    title=$2
    redirect=https://invented.test/callback
    verifier=$(head -c 32 /dev/urandom | b64)
    challenge=$(printf %s "$verifier" | openssl dgst -sha256 -binary | b64)
    metadata=$(jq -n --arg r "$redirect" '{client_name:"Sign-in check",redirect_uris:[$r],
        token_endpoint_auth_method:"none",grant_types:["authorization_code","refresh_token"],response_types:["code"]}')
    answer=$(curl -fsS "$origin/register" -H 'content-type: application/json' -d "$metadata")
    client=$(printf %s "$answer" | jq -r .client_id)
    query="response_type=code&client_id=$(uri "$client")&redirect_uri=$(uri "$redirect")&code_challenge=$challenge&code_challenge_method=S256&state=check&scope=mcp&resource=$(uri "$origin/mcp")"
    location=$(curl -sS -o /dev/null -D - "$origin/authorize" -H "Origin: $origin" \
        --data-urlencode "invitation=$link" --data "$query" | tr -d '\r' | sed -n 's/^[Ll]ocation: //p')
    code=$(printf %s "$location" | sed -n 's/.*[?&]code=\([^&]*\).*/\1/p')
    if [ -z "$code" ] || [ "$code" = "$location" ]; then echo "sign-in refused: $location" >&2; exit 1; fi
    answer=$(curl -fsS "$origin/token" --data-urlencode grant_type=authorization_code --data-urlencode "code=$code" \
        --data-urlencode "redirect_uri=$redirect" --data-urlencode "client_id=$client" \
        --data-urlencode "code_verifier=$verifier" --data-urlencode "resource=$origin/mcp")
    token=$(printf %s "$answer" | jq -r .access_token)
    call=$(jq -n --arg t "$title" '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"add_matter",arguments:{title:$t}}}')
    answer=$(mcp "$origin" "$token" "$call")
    printf %s "$answer" | jq -e '.result.content[0].text' > /dev/null
    echo "$token"
    ;;
list)
    answer=$(mcp "$origin" "$1" '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_matters","arguments":{}}}')
    printf %s "$answer" | jq -r '.result.content[0].text' | jq -r '.matters[].title'
    ;;
*) echo "usage: signin.sh add ORIGIN INVITATION-LINK TITLE | list ORIGIN TOKEN" >&2; exit 2 ;;
esac
