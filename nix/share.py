# Asks the portal for the screen as a browser does: for a monitor or a window. Prints what it may see.
import json
import os

from jeepney import DBusAddress, MatchRule, message_bus, new_method_call
from jeepney.io.blocking import Proxy, open_dbus_connection
from jeepney.wrappers import unwrap_msg

os.environ.setdefault("DBUS_SESSION_BUS_ADDRESS", f"unix:path={os.environ['XDG_RUNTIME_DIR']}/bus")
PORTAL = "org.freedesktop.portal.Desktop"
conn = open_dbus_connection(bus="SESSION")
screen = DBusAddress("/org/freedesktop/portal/desktop", bus_name=PORTAL, interface="org.freedesktop.portal.ScreenCast")
rule = MatchRule(type="signal", interface="org.freedesktop.portal.Request", member="Response")
Proxy(message_bus, conn).AddMatch(rule)


def ask(method, signature, *arguments, **options):
    """What it says comes later, as a signal."""
    options["handle_token"] = ("s", "a" + method)
    with conn.filter(rule) as answers:
        unwrap_msg(conn.send_and_get_reply(new_method_call(screen, method, signature + "a{sv}", (*arguments, options))))
        code, results = conn.recv_until_filtered(answers).body
    if code:
        print(json.dumps({"refused": method}))
        raise SystemExit
    return results


session = ask("CreateSession", "", session_handle_token=("s", "one"))["session_handle"][1]
ask("SelectSources", "o", session, types=("u", 3))
streams = ask("Start", "os", session, "")["streams"][1]
print(json.dumps([about for _, about in streams]))
