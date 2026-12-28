export LC_ALL=C
echo "kernel $(uname -sr)"
echo "arch $(uname -m)"
case $(uname -s) in
Linux)
    awk -F= '/^PRETTY_NAME=/{sub(/^PRETTY_NAME=/,"");gsub(/"/,"");print "os",$0}' /etc/os-release
    awk '/^processor[[:space:]]*:/{n++} END{if(n)print "cores",n}' /proc/cpuinfo
    awk '/^model name[[:space:]]*:/{sub(/^[^:]*: /,""); print "chip",$0; exit}' /proc/cpuinfo
    awk '{print "load",$1,$2,$3;split($4,p,"/");print "tasks",p[2]}' /proc/loadavg
    awk '/^(MemTotal|MemAvailable|SwapFree|SwapTotal|Cached):/{sub(/:/,"",$1); printf "%s %.2f GiB\n",$1,$2/1048576}' /proc/meminfo
    iface=$(ip route get "$target" | awk '{for(i=1;i<NF;i++) if($i=="dev"){print $(i+1);exit}}')
    if [ -n "$iface" ]; then
        path=/sys/class/net/$iface
        for key in address mtu operstate speed; do
            val=$(cat "$path/$key" 2>/dev/null) && echo "$key $val"
        done
        awk -v dev="$iface:" '$1==dev {printf "rxsum %.2f GiB\ntxsum %.2f GiB\nerrors %s / %s\n",$2/1073741824,$10/1073741824,$4,$12}' /proc/net/dev
    fi
    (df -Pk -l 2>/dev/null || df -Pk /) | awk 'NR>1 && ($6=="/" || $1 ~ /^\/dev\//) && $1 !~ /loop/ && !seen[$1]++ {printf "disk %s %.1f / %.1f GiB  %s\n",$6,$3/1048576,$2/1048576,$5}'
    ;;
Darwin)
    echo "os macOS $(sw_vers -productVersion)"
    echo "cores $(sysctl -n hw.logicalcpu)"
    echo "chip $(sysctl -n machdep.cpu.brand_string)"
    sysctl -n vm.loadavg | awk '{print "load",$2,$3,$4}'
    sysctl -n hw.memsize | awk '{printf "MemTotal %.2f GiB\n",$1/1073741824}'
    sysctl -n vm.swapusage | awk '{print "SwapTotal",$3; print "SwapFree",$9}'
    iface=$(route -n get "$target" | awk '/interface:/ {print $2; exit}')
    ifconfig "$iface" | awk '/ether /{print "address",$2} /status:/{print "operstate",$2} /mtu /{print "mtu",$NF}'
    df -Pk /System/Volumes/Data | awk 'NR==2 {printf "disk Data %.1f / %.1f GiB  %s\n",$3/1048576,$2/1048576,$5}'
    ;;
esac
exit 0
