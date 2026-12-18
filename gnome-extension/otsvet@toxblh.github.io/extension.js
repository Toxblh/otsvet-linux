// Otsvet in GNOME Shell:
// - the call window above every other window, on every workspace (on Wayland an app cannot ask for this itself);
// - a green pill in the top bar while a call is on, as Android's: a handset and how long, a click brings the window;
// - the call now as the first entry of the notification list, above every notification and player: who, how long,
//   mute and hang up; a click brings the call window.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';

import Clutter from 'gi://Clutter';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as MessageList from 'resource:///org/gnome/shell/ui/messageList.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const APP_ID = 'dev.otsvet.Call';
const BUS = 'dev.otsvet.Otsvet1';
const PATH = '/dev/otsvet/Calls1';
const IFACE = 'dev.otsvet.Calls1';

const LANG = GLib.get_language_names()[0] ?? 'en';
const WORDS = {
    en: {talking: 'Call', calling: 'Calling', ringing: 'Incoming call', held: 'On hold', mute: 'Mute', hangUp: 'Hang up'},
    ru: {talking: 'Разговор', calling: 'Вызов', ringing: 'Входящий звонок', held: 'На удержании', mute: 'Микрофон', hangUp: 'Завершить'},
    uk: {talking: 'Розмова', calling: 'Виклик', ringing: 'Вхідний дзвінок', held: 'На утриманні', mute: 'Мікрофон', hangUp: 'Завершити'},
};
const W = WORDS[LANG.slice(0, 2)] ?? WORDS.en;

// ringing > active > dialing > held, as the call window picks.
const RANK = {ringing: 0, active: 1, dialing: 2, alerting: 2, held: 3};

function clock(s) {
    const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, sec = s % 60;
    const two = n => String(n).padStart(2, '0');
    return h > 0 ? `${h}:${two(m)}:${two(sec)}` : `${m}:${two(sec)}`;
}

const CallMessage = GObject.registerClass(
class CallMessage extends MessageList.Message {
    constructor(source, ext) {
        super(source);
        this._ext = ext;
        this.add_style_class_name('media-message');
        this._muteButton = this.addMediaControl('microphone-sensitivity-high-symbolic', () => this._ext.mute());
        this._hangButton = this.addMediaControl('call-stop-symbolic', () => this._ext.hangUp());
        this._muteButton.accessible_name = W.mute;
        this._hangButton.accessible_name = W.hangUp;
    }

    show(call) {
        const state = call.state;
        let line;
        if (state === 'active' && call.since)
            line = `${W.talking} · ${clock(Math.max(0, Math.floor((Date.now() - call.since) / 1000)))}`;
        else
            line = {ringing: W.ringing, dialing: W.calling, alerting: W.calling, held: W.held}[state] ?? W.talking;
        const who = call.name || call.number || call.phone_name || 'Otsvet';
        const sub = call.name && call.number ? `${call.number} · ${line}` : line;
        if (this.title !== who)
            this.title = who;
        if (this.body !== sub)
            this.body = sub;
        this._muteButton.child.icon_name = call.muted
            ? 'microphone-sensitivity-muted-symbolic' : 'microphone-sensitivity-high-symbolic';
        this._muteButton.visible = state !== 'ringing';
    }

    vfunc_clicked() {
        this._ext.raise();
        Main.panel.closeCalendar();
    }

    canClose() {
        return false;
    }
});

const CallPill = GObject.registerClass(
class CallPill extends PanelMenu.Button {
    constructor(ext) {
        super(0.5, 'Otsvet', true);
        this._ext = ext;
        const box = new St.BoxLayout({style_class: 'otsvet-pill', y_align: Clutter.ActorAlign.CENTER});
        this._icon = new St.Icon({icon_name: 'call-start-symbolic', style_class: 'otsvet-pill-icon'});
        this._label = new St.Label({text: '', y_align: Clutter.ActorAlign.CENTER, style_class: 'otsvet-pill-label'});
        box.add_child(this._icon);
        box.add_child(this._label);
        this.add_child(box);
        this._box = box;
        this.connect('button-press-event', () => {
            this._ext.raise();
            return Clutter.EVENT_STOP;
        });
        this.connect('touch-event', (_a, e) => {
            if (e.type() === Clutter.EventType.TOUCH_BEGIN)
                this._ext.raise();
            return Clutter.EVENT_STOP;
        });
    }

    show(call) {
        let text;
        if (call.state === 'active' && call.since)
            text = clock(Math.max(0, Math.floor((Date.now() - call.since) / 1000)));
        else
            text = {ringing: W.ringing, dialing: W.calling, alerting: W.calling, held: W.held}[call.state] ?? W.talking;
        if (this._label.text !== text)
            this._label.text = text;
        this._icon.icon_name = call.muted ? 'microphone-sensitivity-muted-symbolic' : 'call-start-symbolic';
        this._box.style_class = call.state === 'held' ? 'otsvet-pill otsvet-pill-held'
            : call.state === 'ringing' ? 'otsvet-pill otsvet-pill-ringing' : 'otsvet-pill';
    }
});

export default class OtsvetExtension extends Extension {
    enable() {
        // The window above.
        this._watched = new Map();
        this._created = global.display.connect('window-created', (_d, w) => this._watch(w));
        for (const a of global.get_window_actors())
            this._watch(a.meta_window);

        // The call in the notification list.
        this._call = null;
        this._message = null;
        this._source = new MessageList.Source({title: 'Otsvet', iconName: 'call-start-symbolic'});
        this._bus = Gio.DBus.session;
        this._changed = this._bus.signal_subscribe(BUS, IFACE, 'CallsChanged', PATH, null,
            Gio.DBusSignalFlags.NONE, (_c, _s, _p, _i, _n, params) => this._calls(params.deep_unpack()[0]));
        this._owner = Gio.bus_watch_name(Gio.BusType.SESSION, BUS, Gio.BusNameWatcherFlags.NONE,
            () => this._ask(), () => this._calls('[]'));
        this._tick = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, () => {
            if (this._message && this._call)
                this._message.show(this._call);
            if (this._pill && this._call)
                this._pill.show(this._call);
            return GLib.SOURCE_CONTINUE;
        });
    }

    disable() {
        global.display.disconnect(this._created);
        for (const [w, ids] of this._watched) {
            for (const id of ids)
                w.disconnect(id);
            if (w.is_above())
                w.unmake_above();
        }
        this._watched = null;

        GLib.source_remove(this._tick);
        Gio.bus_unwatch_name(this._owner);
        this._bus.signal_unsubscribe(this._changed);
        this._drop();
        this._source = null;
        this._bus = null;
    }

    // --- the window above ---

    _ours(w) {
        return w.get_gtk_application_id() === APP_ID || w.get_wm_class() === APP_ID;
    }

    _keep(w) {
        if (!this._ours(w))
            return;
        if (!w.is_above())
            w.make_above();
        if (!w.is_on_all_workspaces())
            w.stick();
    }

    _watch(w) {
        if (!w || this._watched.has(w))
            return;
        // The ids come once the client has said them: asked again when they change.
        const ids = [
            w.connect('notify::wm-class', () => this._keep(w)),
            w.connect('notify::gtk-application-id', () => this._keep(w)),
            // Taken off by hand (the window menu): put back.
            w.connect('notify::above', () => this._keep(w)),
            w.connect('unmanaged', () => {
                for (const id of this._watched?.get(w) ?? [])
                    w.disconnect(id);
                this._watched?.delete(w);
            }),
        ];
        this._watched.set(w, ids);
        this._keep(w);
    }

    // --- the call in the notification list ---

    _view() {
        return Main.panel.statusArea.dateMenu?._messageList?._messageView ?? null;
    }

    _ask() {
        this._bus.call(BUS, PATH, IFACE, 'Calls', null, new GLib.VariantType('(s)'),
            Gio.DBusCallFlags.NONE, 5000, null, (c, res) => {
                try {
                    this._calls(c.call_finish(res).deep_unpack()[0]);
                } catch (e) {
                    this._calls('[]');
                }
            });
    }

    _calls(json) {
        if (!this._source)
            return;
        let rows = [];
        try {
            rows = JSON.parse(json);
        } catch (e) {}
        const live = rows.filter(r => r.state in RANK).sort((a, b) => RANK[a.state] - RANK[b.state]);
        this._call = live[0] ?? null;
        if (!this._call) {
            this._drop();
            return;
        }
        if (!this._pill) {
            this._pill = new CallPill(this);
            Main.panel.addToStatusArea('otsvet-call', this._pill, 1, 'left');
        }
        this._pill.show(this._call);
        const view = this._view();
        if (!view)
            return;
        if (!this._message) {
            this._message = new CallMessage(this._source, this);
            view._addMessageAtIndex(this._message, 0);
            // A player that comes later is put first by the shell: the call goes back above it.
            this._players = view._mediaSource?.connect('player-added', () => {
                GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                    this._first();
                    return GLib.SOURCE_REMOVE;
                });
            });
        }
        this._message.show(this._call);
    }

    _first() {
        const view = this._view();
        if (!view || !this._message || view.messages.indexOf(this._message) <= 0)
            return;
        view._removeMessage(this._message);
        this._message = new CallMessage(this._source, this);
        view._addMessageAtIndex(this._message, 0);
        if (this._call)
            this._message.show(this._call);
    }

    _drop() {
        this._pill?.destroy();
        this._pill = null;
        const view = this._view();
        if (this._players && view?._mediaSource)
            view._mediaSource.disconnect(this._players);
        this._players = null;
        if (this._message && view)
            view._removeMessage(this._message);
        this._message = null;
    }

    mute() {
        const c = this._call;
        if (c)
            this._bus.call(BUS, PATH, IFACE, 'Mute', new GLib.Variant('(sb)', [c.phone, !c.muted]), null,
                Gio.DBusCallFlags.NONE, 5000, null, null);
    }

    hangUp() {
        const c = this._call;
        if (!c)
            return;
        const m = c.state === 'ringing' ? 'Decline' : 'Hangup';
        this._bus.call(BUS, PATH, IFACE, m, new GLib.Variant('(ss)', [c.phone, c.id ?? '']), null,
            Gio.DBusCallFlags.NONE, 5000, null, null);
    }

    raise() {
        Gio.DBus.session.call(APP_ID, '/dev/otsvet/Call', 'org.gtk.Application', 'Activate',
            new GLib.Variant('(a{sv})', [{}]), null, Gio.DBusCallFlags.NONE, 5000, null, null);
    }
}
