function reject(reason) {
    rejected++
    if (rejected <= 8)
        printf "APT_CACHE_BIND_MISMATCH row=%d reason=%s\n", count, reason > "/dev/stderr"
}
function decode(s,   i, a, b, c, result) {
    result = ""
    for (i=1; i<=length(s); i++) {
        c = substr(s,i,1)
        if (c=="%") {
            a=index("0123456789abcdef",tolower(substr(s,i+1,1)))-1
            b=index("0123456789abcdef",tolower(substr(s,i+2,1)))-1
            if (i+2>length(s) || a<0 || b<0)
                return ""
            c=sprintf("%c",16*a+b)
            # Do not allow encoded path separators or ASCII control bytes.
            if (c=="/" || c=="\\" || 16*a+b<32 || 16*a+b==127)
                return ""
            i+=2
        }
        result=result c
    }
    return result
}
NR==FNR {
    if (NF!=3 || $1 in sizes || length($3)!=64 || $3 !~ /^[a-f0-9]+$/) {
        invalid=1
        next
    }
    sizes[$1]=$2
    indexed++
    next
}
substr($0,1,1)==sprintf("%c",39) {
    count++
    prefix=sprintf("%c",39) "https://snapshot.ubuntu.com/ubuntu/20261201T000000Z/"
    if (index($1,prefix)!=1 || substr($1,length($1))!=sprintf("%c",39)) {
        reject("off-origin")
        next
    }
    raw=substr($1,length(prefix)+1,length($1)-length(prefix)-1)
    legacy=raw
    gsub(/%2[bB]/,"+",legacy)
    path=decode(raw)
    if (!(path in sizes)) {
        reject("unknown-signed-path")
        next
    }
    if (!(legacy in sizes))
        reject("legacy-uri-encoding")
    if ($3 !~ /^[0-9]+$/ || $3!=sizes[path]) {
        reject("size-mismatch")
        next
    }
    if ($2 !~ /^[a-zA-Z0-9][a-zA-Z0-9+._~%:-]*\.deb$/) {
        reject("unsafe-cache-name")
        next
    }
    if (used_name[$2]++ || used_path[path]++) {
        reject("duplicate-cache-name-or-path")
        next
    }
    matched++
}
END {
    printf "APT_CACHE_BIND_SUMMARY indexed=%d uri_rows=%d matched=%d legacy_mismatches=%d\n", indexed,count,matched,rejected
    if (invalid || indexed!=184) {
        print "APT_CACHE_BIND_FAILURE manifest-invalid" > "/dev/stderr"
        exit 1
    }
    if (count!=184) {
        print "APT_CACHE_BIND_FAILURE uri-count" > "/dev/stderr"
        exit 1
    }
    if (rejected || matched!=184)
        exit 1
}
