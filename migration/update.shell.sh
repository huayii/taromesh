#!/bin/sh
##### nidaili auto update script.
### (cd ~/temp && cp ~/dev/sources/infinite/utils/latest_update.shell.bin update.shell.bin &&  zip nidaili_openwrt_latest.zip ./update.shell.bin && scp ./nidaili_openwrt_latest.zip updateserver:resty/nginx/updateweb/patches)
#set -x

tsoc=0  # SoC type indicator
socstring=$(cat /proc/cpuinfo | grep 'machine' | tr -s ' ' | cut -d ' ' -f2)  # Get the second word from the machine string

# Check for device's  SoC information
if [ -z "$socstring" ]; then
    socstring=$(cat /opt/nidaili/node/version.txt | grep plateform | cut -d '=' -f2)
fi

if [ "$socstring" == "GainStrong" ] || [ "$socstring" == "Zbtlink" ] ; then
    socstring=$(cat /proc/cpuinfo | grep 'machine' | tr -s ' ' | cut -d ' ' -f3)
fi

# Determine the SoC type based on the machine string
if [ -z "$socstring" ]; then
    echo "SoC string is empty."
    exit 1
fi
echo "SoC string is:$socstring."
# Map SoC strings to their corresponding indices
map_soC() {
    case "$socstring" in
        "MiniBox")
            tsoc=1
            ;;
        "ZBT-WE1526")
            tsoc=11
            ;;
        "ZBT-WE826")
            tsoc=2
            if [ -r "/dev/cdc-wdm0" ]; then  ##means 4g
                tsoc=21
            fi
            ;;
        "ZBT-WR8305RT")
            tsoc=3
            local flashstring=$(dmesg |grep 'spi' |grep 'Kbytes')
            local flash='16384 Kbytes' ##16M flash
            if [ -z "${flashstring##*$flash*}" ]; then
                echo "Flash is:$flash"            
                tsoc=31
            else   ##means 8M flash
                tsoc=32
                echo "SoC:$soc is NOT support OTC!"
            fi            
            ;;
        "ZBT-WG3526")
            tsoc=4
            if [ -r "/dev/cdc-wdm0" ]; then  ##means 4g
                tsoc=41
            fi
            ;;
        "OPENWRT_RK3328")
            tsoc=5
            ;;
        *)
            echo "Unknown SoC type: $socstring"
            exit 1
            ;;
    esac
}
map_soC

#tsoc=5
# Determine the ROM / patch filename based on the SoC type
case $tsoc in
    1)
        romfile="ar71xx-minibox-v1.bin"
        ;;
    11)
        romfile="mt7620-zbt-we1526.bin"
        ;;
    2)
        romfile="mt7620-zbt-we826.bin"
        ;;
    21)
        romfile="4g-mt7620-zbt-we826.bin"
        ;;
    3|31|32)
        romfile="mt7620n-zbt-wr8305rt.bin"
        ;;
    4|41)
        romfile="mt7621-zbt-wg3526.bin"
        ;;
    5)
        romfile="nidaili_rk3328-latest.bin"
        ;;
    *)
        romfile="rom_unknown.bin"  # Default ROM file if SoC type is not recognized
        ;;
esac

patchfile=""
case $tsoc in
    1|11)
     patchfile="nidaili_bin_ar71xx.tar.gz"
     ;;
    2|21|3|31|32)
     patchfile="nidaili_bin_7620.tar.gz"
     ;;
    4|41)
     patchfile="nidaili_bin_7621.tar.gz"
     ;;
    5)
     patchfile="nidaili_bin_rk3328.tar.gz"
     ;;
    *)
     patchfile="patch_unkown.tar.gz"
     ;;
esac

# Function to download ROM file
download_file() {
    local filename=$1
    local ispatch=$2
    local downloadurl="http://update.example.com/openwrt/${filename}"
    if [ "$ispatch" -eq "1" ]; then
        downloadurl="http://update.example.com/patches/${filename}"
    fi
    wget -O "/tmp/${filename}" "${downloadurl}"
    if [ "$?" -ne "0" ]; then
        echo "Download of ${filename} failed from: ${downloadurl}"
        return 1
    else
        echo "Downloaded ${filename} to /tmp/"
        return 0
    fi
}

# Function to update ROM
update_rom() {
    local backupfile=$1
    download_file "${romfile}" 0
    if [ "$?" -ne "0" ]; then
        echo "Update ROM file failed due to download failed."
        return 1       
    fi
    if [ -z "$backupfile" ]; then
        echo "Update ROM using file:/tmp/${romfile}"
        sysupgrade "/tmp/${romfile}"
    elif [ -f "$backupfile" ]; then
        sysupgrade -f "$backupfile" "/tmp/${romfile}"
        echo "Update ROM using file:/tmp/${romfile},backup file:${backupfile}"        
    else
        ###use arguemts
        sysupgrade "$backupfile" "/tmp/${romfile}"
        echo "Update ROM using file:/tmp/${romfile},argment:${backupfile}"    
    fi
}

# Function to update patch files
update_patch_files() {
    local patchName=$1
    local targetDir=$2
    download_file "${patchName}" 1
    if [ "$?" -ne "0" ]; then
        echo "Updated patch files failed for :${patchName}"
        return 1
    fi
    local temppath="/tmp/patches"
    if [ -d "$temppath" ]; then
        cd $temppath
        rm * -fr
    else
        mkdir -p "$temppath"
    fi
    tar -xzf "/tmp/${patchName}" -C "$temppath"
    if [ -f  "$temppath/node" ] ; then
        #update /opt/nidaili/node/node
        cp "$temppath/node" "/opt/nidaili/node/node" && rm "$temppath/node"
    fi
    if [ -f  "$temppath/webclient" ] ; then
        #update /opt/nidaili/clientweb/webclient
        cp "$temppath/webclient" "/opt/nidaili/clientweb/webclient" && rm "$temppath/webclient"
    fi
    if [ -f  "$temppath/nvpnauth" ] ; then
        #update /usr/bin/nvpnauth
        cp "$temppath/nvpnauth" "/usr/bin/nvpnauth" && rm "$temppath/nvpnauth"
    fi
    if find "$temppath" -maxdepth 1 -type f -name "lib*.so.*" 2>/dev/null; then
        # 如果存在 .so 文件，则将它们复制到 /usr/lib 目录 
        local target_dir="/usr/lib"
        find "$temppath" -maxdepth 1 -type f -name "lib*.so.*" -exec cp {} "$target_dir" \;
        echo "Copied all .so files from $temppath to $target_dir."
        cd $temppath
        rm lib*.so.* -f
    fi
    if [ "$tsoc" == "5" ]; then
        echo "need delete openvpn config file for OPENWRT_RK3328,so it can re-create when restart."
        rm /etc/openvpn/*.conf -f
    fi
    if [ -d "$temppath" ]; then
        # 切换到 $temppath 目录
        cd "$temppath" || exit 1
        # 使用 find 命令复制所有文件到目标目录 $targetDir
        cp -r * "$targetDir"
    fi
    echo "Updated patch files from $temppath to ${targetDir}"
    return 0
}

# Function to update executables and web resources
update_patch_executable() {
    update_patch_files "${patchfile}" "/"
}

update_patch_res() {
    update_patch_files "webresources.tar.gz" "/opt/nidaili/clientweb"
}

#should make vpn service secure default
make_vpn_service_secure_execute(){
  local version="0"
  if [ -f "/opt/nidaili/node/node" ]; then
    version=$(/opt/nidaili/node/node --version | cut -d ':' -f2)
  fi
  if [ "$version" \< "70050" ]; then
    echo "num1 is less than num2"
    local file="/etc/nidaili/node/init.sql"
    echo "UPDATE tm_proxy_service SET type=522 WHERE id = 1;" >> $file
    if [ "$tsoc" == "5" ]; then
        ##rk3328 disable tcp protocol
        echo "delete from tm_setting where name='System.excludeprotos';" >> $file
        echo "INSERT INTO tm_setting(grp,name,ivalue) VALUES(0,'System.excludeprotos',X'0800000000000000');" >> $file
    fi
  fi
}
# Function to backup files and upgrade ROM
backup_file_and_upgrade_rom() {
    if [ "$tsoc" == "5" ]; then
        echo "Not support ROM update for OPENWRT_RK3328."
        exit 1
    fi

    if [ "$tsoc" == "3" ] || [ "$tsoc" == "31" ] || [ "$tsoc" == "32" ]; then
        echo "Not support ROM update for mt7620n-zbt-wr8305rt."
        exit 1
    fi
    #lock server for user's publish service and when SOC=rk3328
    make_vpn_service_secure_execute
    
    echo "Begin to execute sysupgrade command..."
    mv /etc/nidaili/node/*.json /tmp/
    mv /etc/config/firewall /tmp/
    mv /etc/config/system /tmp/
    mv /etc/config/uhttpd /tmp/
    ##需要覆盖和更新都需要mv 到/tmp 目录下，留下的回备份,升级后自动恢复。
    mv /etc/openvpn/*.conf /tmp/
    mv /etc/openvpn/*.tpl /tmp/
    mv /etc/openvpn/ca.crt /tmp/
    mv /etc/openvpn/server.* /tmp/
    mv /etc/openvpn/dh2048.pem /tmp/
    rm /etc/openvpn/*.conf.bak
    local backupfile="/tmp/backconf.tar.gz"
    tar -czvf "$backupfile" /etc/nidaili/node/ /etc/openvpn/ /etc/config/ /etc/crontabs/
    mv /tmp/firewall /tmp/system /tmp/uhttpd /etc/config/
    #mv /tmp/*.json /etc/nidaili/node/   ###no long use json files. 固件升级后会重启，没必要进行恢复了。。
    #mv /tmp/*.conf /etc/openvpn/
    #mv /tmp/*.tpl /etc/openvpn/
    update_rom "$backupfile"
}

# Execute the update based on SOC type
if [ "$tsoc" == "5" ] || [ "$tsoc" == "11" ]; then
    make_vpn_service_secure_execute && update_patch_executable && update_patch_res && reboot
else
    backup_file_and_upgrade_rom
fi
