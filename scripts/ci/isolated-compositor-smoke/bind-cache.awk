# Bind cache filenames selected by the same APT invocation to reviewed signed bytes.
NR == FNR {
    if (NF != 3 || $1 in signed_size || length($3) != 64 || $3 !~ /^[0-9a-f]+$/)
        exit 1
    signed_size[$1] = $2
    signed_sum[$1] = $3
    next
}
substr($0,1,1) == sprintf("%c",39) {
    prefix = sprintf("%c",39) "https://snapshot.ubuntu.com/ubuntu/20261201T000000Z/"
    if (index($1,prefix) != 1 || substr($1,length($1)) != sprintf("%c",39))
        exit 1
    path = substr($1,length(prefix)+1,length($1)-length(prefix)-1)
    gsub(/%2[bB]/, "+", path)
    if (!(path in signed_size) || $3 != signed_size[path] ||
        $2 !~ /^[a-zA-Z0-9][a-zA-Z0-9+._~%:-]*\.deb$/ || $2 in used_name || path in used_path)
        exit 1
    used_name[$2] = used_path[path] = 1
    printf "%s\t%s\t%s\n", $2, $3, signed_sum[path]
    count++
}
END {
    if (count != 184)
        exit 1
}
