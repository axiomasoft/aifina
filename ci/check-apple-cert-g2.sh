#!/usr/bin/env bash
# OpenSSL 3. The Developer ID issuer carries the generation. The subject carries a team ID.
set -euo pipefail
export LC_ALL=C

check_cert() {
    local fields expiry
    fields=$(openssl x509 -in "$1" -noout -issuer -subject -nameopt sep_multiline,sname,esc_ctrl \
        -enddate -dateopt iso_8601) || return 1
    if ! grep -Eq '^[[:space:]]*OU=G2$' <<<"${fields%%subject=*}"; then
        echo "Expected Developer ID issuer OU=G2" >&2
        return 1
    fi
    expiry=${fields##*notAfter=}
    if [[ ! $expiry =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}[[:space:]] || ! ${expiry:0:10} > 2027-02-01 ]] ||
        ! openssl x509 -in "$1" -noout -checkend 0 >/dev/null; then
        echo "Certificate must remain valid beyond 2027-02-01 (notAfter=$expiry)" >&2
        return 1
    fi
}

self_test() (
    dir=$(mktemp -d)
    trap 'rm -r "$dir"' EXIT
    openssl genpkey -algorithm ED25519 -out "$dir/key"
    : > "$dir/index"
    echo 01 > "$dir/serial"
    cat > "$dir/ca.cnf" <<CONF
[ca]
default_ca = fixtures
[fixtures]
database = $dir/index
serial = $dir/serial
new_certs_dir = $dir
default_md = default
policy = names
[names]
commonName = supplied
organizationalUnitName = supplied
CONF
    fixture() {
        openssl req -new -key "$dir/key" -subj "/CN=$1/OU=$2" -out "$dir/req"
        openssl ca -batch -selfsign -notext -config "$dir/ca.cnf" -keyfile "$dir/key" \
            -in "$dir/req" -startdate 200101000000Z -enddate "$3" -out "$dir/$1.pem" 2>"$dir/log" ||
            { cat "$dir/log" >&2; exit 1; }
    }
    fixture good G2 491231235959Z
    fixture expired G2 210101000000Z
    fixture cutoff G2 270201000000Z
    fixture non-G2 G20 491231235959Z
    # Distinguish a G2 issuer from a G2 string supplied in the leaf alone.
    leaf() {
        openssl req -new -key "$dir/key" -subj "/CN=Developer/OU=$2" -out "$dir/req"
        openssl x509 -req -in "$dir/req" -CA "$dir/$1.pem" -CAkey "$dir/key" \
            -set_serial 42 -days 3650 -out "$dir/$3.pem" 2>"$dir/log"
    }
    leaf good TEAM valid-leaf
    leaf non-G2 G2 wrong-issuer
    check_cert "$dir/valid-leaf.pem"
    for case_name in expired cutoff non-G2 wrong-issuer; do
        if check_cert "$dir/$case_name.pem" 2>"$dir/log"; then
            echo "Unexpected acceptance of $case_name" >&2
            exit 1
        fi
        case "$case_name" in
            non-G2|wrong-issuer) grep -q 'issuer OU=G2' "$dir/log" ;;
            *) grep -q 'beyond 2027-02-01' "$dir/log" ;;
        esac
    done
    echo 'Developer ID G2 certificate checks passed'
)

if (( $# != 1 )); then
    echo "Usage: $0 CERT.pem | --self-test" >&2
    exit 2
fi
if [[ $1 == --self-test ]]; then self_test; else check_cert "$1"; fi
