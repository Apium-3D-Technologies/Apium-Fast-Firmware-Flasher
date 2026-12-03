# Invoked by fff setup, with generated rules on standard input.
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
user=$1
serial_group=$2

case "$serial_group" in
    ''|dialout|uucp) ;;
    *) exit 2 ;;
esac
getent passwd "$user" >/dev/null
dst=/etc/udev/rules.d/70-fff.rules
if [ -e "$dst" ] && ! grep -Fxq -- '# Managed by fff setup. Reconnect devices after changes.' "$dst"; then
    printf '%s\n' "The existing $dst is managed outside FFF." >&2
    exit 1
fi
if ! getent group fff-usb >/dev/null; then
    groupadd --system fff-usb
fi
staged=$(mktemp /etc/udev/rules.d/.fff-rules.XXXXXXXX)
trap 'rm -f -- "$staged"' EXIT
cat > "$staged"
chmod 0644 "$staged"
if ! cmp -s -- "$staged" "$dst"; then
    mv -T -- "$staged" "$dst"
fi

groups=fff-usb
if [ -n "$serial_group" ]; then
    groups="$groups,$serial_group"
fi
usermod -a -G "$groups" -- "$user"
udevadm control --reload-rules

# Apply only FFF's supported USB IDs; avoid re-enumerating unrelated host devices.
# Group membership is refreshed by FFF's unprivileged continuation when needed.
sed -n 's/.*ATTR{idVendor}=="\([0-9a-f]*\)".*ATTR{idProduct}=="\([0-9a-f]*\)".*/\1 \2/p' "$dst" | sort -u |
while read -r vid pid; do
    udevadm trigger --action=add --subsystem-match=usb --attr-match="idVendor=$vid" --attr-match="idProduct=$pid"
done
udevadm settle --timeout=10
