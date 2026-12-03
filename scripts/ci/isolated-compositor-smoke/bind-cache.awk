# Bind APT cache destinations to exact signed archive paths, sizes and hashes.
function refuse(reason) {
    failed=1
    printf "APT_CACHE_BIND_FAILURE reason=%s uri_row=%d\n", reason, count > "/dev/stderr"
    exit 1
}
function decode(value,   offset, high, low, byte, char, output) {
    output=""
    for (offset=1; offset<=length(value); offset++) {
        char=substr(value,offset,1)
        if (char=="%") {
            high=index("0123456789abcdef",tolower(substr(value,offset+1,1)))-1
            low=index("0123456789abcdef",tolower(substr(value,offset+2,1)))-1
            if (offset+2>length(value) || high<0 || low<0)
                return ""
            byte=16*high+low
            char=sprintf("%c",byte)
            if (char=="/" || char=="\\" || byte<32 || byte>=127)
                return ""
            offset+=2
        }
        output=output char
    }
    return output
}
function archive_path(value,   part, i, n) {
    if (value !~ /^pool\/[a-zA-Z0-9+._~\/-]+\.deb$/)
        return 0
    n=split(value,part,"/")
    for (i=1; i<=n; i++)
        if (part[i]=="" || part[i]=="." || part[i]=="..")
            return 0
    return 1
}
NR==FNR {
    if (NF!=3 || !archive_path($1) || $1 in signed_size ||
        $2 !~ /^[1-9][0-9]*$/ || length($3)!=64 || $3 !~ /^[a-f0-9]+$/)
        refuse("signed-manifest")
    signed_size[$1]=$2
    signed_sum[$1]=$3
    indexed++
    next
}
substr($0,1,1)==sprintf("%c",39) {
    count++
    prefix=sprintf("%c",39) "https://snapshot.ubuntu.com/ubuntu/20261201T000000Z/"
    if (NF!=4)
        refuse("uri-format")
    if (index($1,prefix)!=1 || substr($1,length($1))!=sprintf("%c",39))
        refuse("origin")
    path=decode(substr($1,length(prefix)+1,length($1)-length(prefix)-1))
    if (!archive_path(path) || !(path in signed_size))
        refuse("signed-path")
    decoded_name=decode($2)
    if ($2 !~ /^[a-zA-Z0-9][a-zA-Z0-9+._~%:-]*\.deb$/ ||
        decoded_name !~ /^[a-zA-Z0-9][a-zA-Z0-9+._~:-]*\.deb$/)
        refuse("cache-name")
    if ($3 !~ /^[1-9][0-9]*$/ || $3!=signed_size[path])
        refuse("size")
    if ($2 in used_name || path in used_path)
        refuse("duplicate-name-or-path")
    used_name[$2]=used_path[path]=1
    printf "%s\t%s\t%s\n",$2,$3,signed_sum[path]
}
END {
    if (!failed && (indexed!=184 || count!=184))
        refuse("inventory-count")
}
