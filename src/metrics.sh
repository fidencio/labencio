export LC_ALL=C
disk=$(df -Pk / | awk 'END {print $5}')
temp=-
kind=CPU
case $(uname -s) in
Darwin)
    iface=$(route -n get "$target" | awk '/interface:/ {print $2; exit}')
    network() {
        netstat -ibn -I "$iface" | awk 'NR==1 {for(i=1;i<=NF;i++){if($i=="Ibytes")rx=i; if($i=="Obytes")tx=i}} /<Link#/ && rx && tx {print $rx,$tx;exit}'
    }
    start=$(network)
    ram=$(vm_stat | awk -v total="$(sysctl -n hw.memsize)" 'NR==1 {page=$8} /Pages free:|Pages speculative:|Pages inactive:/ {free+=$NF} END {if(page && total && free) printf "%.0f",100*(1-free*page/total)}')
    cpu=$(top -l 2 -s 1 -n 0 | awk '/^CPU usage:/ {idle=$7; n++} END {if(n>=2) printf "%.1f",100-idle}')
    end=$(network)
    disk=$(df -Pk /System/Volumes/Data | awk 'END {print $5}')
    boot=$(sysctl -n kern.boottime | awk '{print int($4)}')
    up=$(($(date +%s)-boot))
    # Noninteractive SSH shells often omit Homebrew from PATH.
    mac_temperature() {
        PATH="$PATH:/opt/homebrew/bin:/usr/local/bin"
        if command -v macmon >/dev/null; then
            macmon pipe -s 1 -i 100 2>/dev/null |
                plutil -extract temp.cpu_temp_avg raw -o - - 2>/dev/null
        fi
        if command -v osx-cpu-temp >/dev/null; then
            osx-cpu-temp 2>/dev/null
        fi
    }
    temp=$(mac_temperature | awk '
        /^[0-9]+([.][0-9]+)?(°C)?$/ && $1+0 > 0 && $1+0 <= 150 {
            printf "%.0f", $1*1000; exit
        }')
    ;;
Linux)
    iface=$(ip route get "$target" | awk '{for(i=1;i<NF;i++) if($i=="dev"){print $(i+1);exit}}')
    network() {
        awk -v dev="$iface:" '$1==dev {print $2,$10;exit}' /proc/net/dev
    }
    start=$(network)
    ram=$(awk '/^MemTotal:/ {total=$2} /^MemAvailable:/ {if(total) printf "%.0f",100*(1-$2/total)}' /proc/meminfo)
    counters() {
        awk '/^cpu / {print $2+$3+$4+$5+$6+$7+$8+$9,$5+$6; exit}' /proc/stat
    }
    before=$(counters)
    sleep 1
    end=$(network)
    cpu=$(counters | awk -v initial="$before" '{split(initial,a); dt=$1-a[1]; if(dt>0) printf "%.1f",100*(dt-$2+a[2])/dt}')
    up=$(cut -d. -f1 /proc/uptime)
    for z in /sys/class/thermal/thermal_zone*; do
        [ -r "$z/type" ] || continue
        case $(cat "$z/type") in
            x86_pkg_temp|cpu-thermal|cpu_thermal) temp=$(cat "$z/temp"); kind=CPU; break ;;
            acpitz) temp=$(cat "$z/temp"); kind=ACPI ;;
        esac
    done
    ;;
*) exit 1 ;;
esac
rates=$(awk -v a="$start" -v b="$end" 'BEGIN {if(split(a,x)==2 && split(b,y)==2 && y[1]>=x[1] && y[2]>=x[2]) printf "%.0f %.0f",y[1]-x[1],y[2]-x[2]}')
echo "net ${iface:--} ${rates:-- -}"
echo "usage $kind ${temp:--} $disk $up ${cpu:--} ${ram:--}"
