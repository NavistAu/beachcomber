# Build the plugin into the default plugin directory.
dir="${XDG_CONFIG_HOME:-$HOME/.config}/beachcomber/plugins"
mkdir -p "$dir"
case "$(uname)" in
  Darwin) cc -shared -o "$dir/libmoon.dylib" moon.c ;;
  *)      cc -shared -fPIC -o "$dir/libmoon.so" moon.c ;;
esac
