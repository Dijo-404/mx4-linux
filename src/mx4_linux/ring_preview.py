"""Accessible ring assignment preview with finite native motion."""

import math
from time import monotonic

from .gtk_support import Gdk, Gtk
from gi.repository import GObject, Graphene, Gsk, Pango
from .motion import Transition
from .ring_icons import action_icon
from .ring_model import RingGeometry

# The editor diagram keeps its roomier labeled layout; the popup ring is compact.
ORBIT_RADIUS, BUTTON_RADIUS, CENTER_RADIUS = 116, 26, 16
# Clears the selection halo (radius + 4) by about 6px around the selected pill.
LABEL_GAP = 12
# Top/bottom pills have 6px less padding toward their face than side pills (2px vs 8px).
CAPTION_LIFT = 6


def button_center(index):
    return ORBIT_RADIUS * math.sin(index * math.pi / 4), -ORBIT_RADIUS * math.cos(index * math.pi / 4)


class RingPreview(Gtk.Box):
    """Show the overlay's eight positions without executing assigned actions."""

    # One provider per display, shared by all recreated editor/popup instances.
    _style_providers = {}

    def __init__(self, config, on_selected=None):
        super().__init__(hexpand=True)
        self.set_layout_manager(None)
        self._positions = {}
        self._widths = {}  # caption widths; GTK's natural width ignores ellipsizing
        self.on_selected = on_selected
        self.selected = None
        self.tick_id = 0
        self.reveal = Transition(1, duration=0.24)
        self.selection_reveal = Transition(1, duration=0.16)
        self.settings = Gtk.Settings.get_default()
        self._settings_handler = 0
        self._preview_scale = 1
        self._cy = 190
        self.add_css_class("mx4-ring-preview")
        self.update_property(
            [Gtk.AccessibleProperty.LABEL],
            [
                "Actions Ring assignment preview. Arrow keys or numbers 1 through 8 select; Enter or Space edits the assignment."
            ],
        )
        display = Gdk.Display.get_default()
        if display not in self._style_providers:
            css = Gtk.CssProvider()
            css.load_from_string("""
                .mx4-ring-preview {
                    font-family: "Berkeley Mono", "JetBrains Mono", "IBM Plex Mono", "Adwaita Mono", monospace;
                }
                .mx4-ring-preview button.preview-ring-action {
                    background: #201d1d; color: #fdfcfc;
                    border: 1px solid #787474;
                    border-radius: 9999px; padding: 0;
                    box-shadow: none;
                    min-width: 0; min-height: 0;
                    transition: background-color 120ms ease-out, color 120ms ease-out, border-color 140ms ease-out;
                }
                .mx4-ring-preview button.preview-ring-action:hover {
                    background: #302c2c; border-color: #b9b5b5;
                }
                .mx4-ring-preview button.preview-ring-action > image {
                    transform: scale(1);
                    transition: transform 160ms cubic-bezier(.2,.8,.2,1);
                }
                .mx4-ring-preview button.preview-ring-action:hover > image {
                    transform: scale(1.12);
                }
                /* Like the main window's mouse callouts: a light fill and a focus-blue border. */
                .mx4-ring-preview button.preview-ring-action.selected {
                    background: #f1eeee; color: #201d1d; border-color: #77acdf;
                }
                .mx4-ring-preview button.preview-ring-action:focus-visible {
                    outline: 2px solid #77acdf; outline-offset: 3px;
                }
                /* Captions are quiet text beside their face; only the edited one gets a pill,
                 * bordered in the same blue as the selected face and the main window's callouts. */
                .mx4-ring-preview label.preview-ring-label {
                    background: transparent; color: #b9b5b5;
                    border: 1px solid transparent; border-radius: 9999px;
                    padding: 2px 8px; font-size: 12px;
                    transition: color 120ms ease-out, background-color 120ms ease-out, border-color 140ms ease-out;
                }
                /* Each caption is its face's next sibling, so hover/focus lifts the matching name. */
                .mx4-ring-preview button.preview-ring-action:hover + label.preview-ring-label,
                .mx4-ring-preview button.preview-ring-action:focus-visible + label.preview-ring-label {
                    color: #fdfcfc;
                }
                .mx4-ring-preview label.preview-ring-label.selected {
                    background: #302c2c; color: #fdfcfc; border-color: #77acdf;
                }
                .mx4-ring-preview .preview-ring-center {
                    background: transparent; color: #9a9898;
                    border: 1px solid #fdfcfc1f; border-radius: 9999px;
                }
                .mx4-light .mx4-ring-preview button.preview-ring-action {
                    background: #fdfcfc; color: #201d1d; border-color: #787474;
                }
                .mx4-light .mx4-ring-preview button.preview-ring-action:hover {
                    background: #f1eeee; border-color: #201d1d;
                }
                .mx4-light .mx4-ring-preview button.preview-ring-action.selected {
                    background: #201d1d; color: #fdfcfc; border-color: #0056b3;
                }
                .mx4-light .mx4-ring-preview button.preview-ring-action:focus-visible {
                    outline-color: #0056b3;
                }
                .mx4-light .mx4-ring-preview label.preview-ring-label {
                    color: #646262;
                }
                .mx4-light .mx4-ring-preview button.preview-ring-action:hover + label.preview-ring-label,
                .mx4-light .mx4-ring-preview button.preview-ring-action:focus-visible + label.preview-ring-label {
                    color: #201d1d;
                }
                .mx4-light .mx4-ring-preview label.preview-ring-label.selected {
                    background: #f1eeee; color: #201d1d; border-color: #0056b3;
                }
                .mx4-light .mx4-ring-preview .preview-ring-center {
                    color: #646262; border-color: #0f00001f;
                }
                .mx4-ring-preview.reduced-motion button, .mx4-ring-preview.reduced-motion label,
                .mx4-ring-preview.reduced-motion image {
                    transition: none;
                }
                .mx4-ring-preview.reduced-motion button.preview-ring-action > image {
                    transform: none;
                }
            """)
            Gtk.StyleContext.add_provider_for_display(display, css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
            self._style_providers[display] = css
        self.canvas = Gtk.DrawingArea()
        self.canvas.set_can_target(False)
        self.canvas.update_state([Gtk.AccessibleState.HIDDEN], [True])
        self.canvas.set_draw_func(self.draw)
        self.put(self.canvas, 0, 0)
        self.buttons, self.icons, self.labels = [], [], []
        # Labels sit outside the circles, preserving the overlay's clockwise order.
        for index in range(8):
            x, y = button_center(index)
            button = Gtk.Button(width_request=BUTTON_RADIUS * 2, height_request=BUTTON_RADIUS * 2)
            button.add_css_class("preview-ring-action")
            icon = Gtk.Image(pixel_size=24)
            button.set_child(icon)
            button.connect("clicked", self._clicked, index)
            self.put(button, 320 + x - BUTTON_RADIUS, 190 + y - BUTTON_RADIUS)
            label = Gtk.Label(
                single_line_mode=True,
                ellipsize=Pango.EllipsizeMode.END,
                max_width_chars=22,
                xalign=0 if 0 < index < 4 else 1 if index > 4 else 0.5,
            )
            label.add_css_class("preview-ring-label")
            label.set_can_target(False)
            self.put(label, 0, 0)
            self.buttons.append(button)
            self.icons.append(icon)
            self.labels.append(label)
        self.center = center = Gtk.Image(
            icon_name="window-close-symbolic",
            pixel_size=12,
            width_request=CENTER_RADIUS * 2,
            height_request=CENTER_RADIUS * 2,
        )
        center.add_css_class("preview-ring-center")
        center.set_can_target(False)
        center.update_state([Gtk.AccessibleState.HIDDEN], [True])
        self.put(center, 320 - CENTER_RADIUS, 190 - CENTER_RADIUS)
        keys = Gtk.EventControllerKey()
        keys.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
        keys.connect("key-pressed", self.key_pressed)
        self.add_controller(keys)
        self.connect("map", self.mapped)
        self.connect("unmap", self.unmapped)
        self.motion_preference_changed()
        self.update_config(config)

    def update_config(self, config):
        self.config = config
        self.geometry = RingGeometry(config.get("ring_scale", 100))
        self.layout_preview(self.get_width() or 620)
        groups = config.get("ring_groups", {})
        for index, action_id in enumerate(config["ring"]):
            action = config["actions"][action_id]
            label = action.get("label", action_id)
            grouped = str(index) in groups
            self.icons[index].set_from_icon_name(action_icon(action, grouped=grouped))
            self.labels[index].set_text(label)
            description = f"{index + 1}. {label}" + (". Action group" if grouped else "")
            self.buttons[index].set_tooltip_text(description)
            self.buttons[index].update_property([Gtk.AccessibleProperty.LABEL], [description])
        self.queue_resize()

    def select(self, index):
        if type(index) is not int or not 0 <= index < 8:
            return
        if self.selected != index:
            self.selection_reveal.move(0, animate=False)
            self.selection_reveal.move(1, animate=self.animations_enabled() and self.get_mapped())
            self.animate()
        self.selected = index
        for position, (button, label) in enumerate(zip(self.buttons, self.labels)):
            for widget in (button, label):
                if position == index:
                    widget.add_css_class("selected")
                else:
                    widget.remove_css_class("selected")
            # Native button semantics announce the currently edited assignment.
            pressed = GObject.Value(GObject.TYPE_INT, int(position == index))
            button.update_state([Gtk.AccessibleState.PRESSED], [pressed])
        self.canvas.queue_draw()

    def _clicked(self, _button, index):
        self.select(index)
        if self.on_selected:
            self.on_selected(index)

    def key_pressed(self, _controller, keyval, _keycode, modifiers):
        if modifiers & (Gdk.ModifierType.CONTROL_MASK | Gdk.ModifierType.ALT_MASK | Gdk.ModifierType.SUPER_MASK):
            return False
        if Gdk.KEY_1 <= keyval <= Gdk.KEY_8:
            index = keyval - Gdk.KEY_1
        elif keyval in (Gdk.KEY_Right, Gdk.KEY_Down, Gdk.KEY_Left, Gdk.KEY_Up):
            direction = 1 if keyval in (Gdk.KEY_Right, Gdk.KEY_Down) else -1
            root = self.get_root()
            focus = root.get_focus() if root else None
            focused = next((i for i, button in enumerate(self.buttons) if button is focus), self.selected)
            index = ((focused if focused is not None else -direction) + direction) % 8
        elif keyval in (Gdk.KEY_Home, Gdk.KEY_End):
            index = 0 if keyval == Gdk.KEY_Home else 7
        else:
            return False
        self.buttons[index].grab_focus()
        # Selection stays inside the preview. Native activation (Enter/Space
        # or a click) alone moves focus to the editor's assignment control.
        self.select(index)
        return True

    def animations_enabled(self):
        return self.settings.get_property("gtk-enable-animations")

    def mapped(self, *_):
        if not self._settings_handler:
            self._settings_handler = self.settings.connect(
                "notify::gtk-enable-animations", self.motion_preference_changed
            )
        self.motion_preference_changed()
        self.reveal.move(0, animate=False)
        self.reveal.move(1, animate=self.animations_enabled())
        self.apply_frame(monotonic())
        self.animate()

    def unmapped(self, *_):
        self.stop_animation()
        if self._settings_handler:
            self.settings.disconnect(self._settings_handler)
            self._settings_handler = 0

    def animate(self):
        if self.get_mapped() and self.animations_enabled() and not self.tick_id:
            self.tick_id = self.add_tick_callback(self.tick)

    def stop_animation(self):
        if self.tick_id:
            self.remove_tick_callback(self.tick_id)
            self.tick_id = 0

    def motion_preference_changed(self, *_):
        if self.animations_enabled():
            self.remove_css_class("reduced-motion")
        else:
            self.add_css_class("reduced-motion")
            self.stop_animation()
            for transition in (self.reveal, self.selection_reveal):
                transition.move(transition.target, animate=False)
            self.apply_frame(monotonic())

    def apply_frame(self, now):
        progress = self.reveal.value(now)
        for index, (button, label) in enumerate(zip(self.buttons, self.labels)):
            opacity = max(0, min(1, (progress - 0.025 * index) / (1 - 0.025 * index)))
            button.set_opacity(opacity)
            label.set_opacity(opacity)
        self.canvas.queue_draw()

    def tick(self, _widget, _clock):
        now = monotonic()
        self.apply_frame(now)
        active = self.get_mapped() and any(t.active(now) for t in (self.reveal, self.selection_reveal))
        if not active:
            self.tick_id = 0
        return active

    def draw(self, _area, cr, width, height):
        scale = self._preview_scale
        cx, cy = width / 2, self._cy
        cr.set_line_width(1)
        cr.set_source_rgba(0.49, 0.47, 0.47, 0.25)
        cr.arc(cx, cy, 116 * scale, 0, math.tau)
        cr.stroke()
        if self.selected is not None:
            x, y = button_center(self.selected)
            progress = self.selection_reveal.value()
            cr.set_source_rgba(0.467, 0.675, 0.875, 0.35 + 0.35 * progress)
            cr.set_line_width(1.5)
            cr.arc(
                cx + x * scale,
                cy + y * scale,
                # Grows outward to radius + 4 so it never crosses the selected caption.
                BUTTON_RADIUS * scale + 2 + 2 * progress,
                0,
                math.tau,
            )
            cr.stroke()

    def _scene(self, width):
        """Scale and vertical centre for a width, without side effects (safe to call while measuring)."""
        # Fit the entire scaled scene; keep text readable rather than scaling fonts.
        saved_scale = self.geometry.scale
        scale = saved_scale * min(1, max(1, width) / (640 * saved_scale))
        outward = BUTTON_RADIUS * scale + LABEL_GAP
        # Room above the top caption; the scene is symmetric, so the bottom gets the same.
        caption = self.labels[0].measure(Gtk.Orientation.VERTICAL, -1).natural
        return scale, max(190 * scale, ORBIT_RADIUS * scale + outward + CAPTION_LIFT + caption)

    def layout_preview(self, width):
        scale, cy = self._scene(width)
        self._preview_scale = scale
        radius = BUTTON_RADIUS * scale
        outward = radius + LABEL_GAP
        cx = width / 2
        self._cy = cy
        self._preview_height = round(2 * cy)
        self.canvas.set_size_request(width, self._preview_height)
        for index, (button, icon, label) in enumerate(zip(self.buttons, self.icons, self.labels)):
            x, y = button_center(index)
            fx, fy = cx + x * scale, cy + y * scale
            diameter = round(radius * 2)
            button.set_size_request(diameter, diameter)
            icon.set_pixel_size(round(24 * scale))
            self.move(button, fx - diameter / 2, fy - diameter / 2)
            # Like the overlay callout: captions sit on the face's outward side at a
            # fixed gap, keep their font size and ellipsize rather than wrap.
            minimum, natural, _, _ = label.measure(Gtk.Orientation.HORIZONTAL, -1)
            if index % 4 == 0:
                w = max(minimum, min(natural, round(width) - 4))
                lx = fx - w / 2
            elif index < 4:
                w = max(minimum, min(natural, round(width - fx - outward - 2)))
                lx = fx + outward
            else:
                w = max(minimum, min(natural, round(fx - outward - 2)))
                lx = fx - outward - w
            h = label.measure(Gtk.Orientation.VERTICAL, w).natural
            ly = (
                fy - outward - CAPTION_LIFT - h
                if index == 0
                else fy + outward + CAPTION_LIFT
                if index == 4
                else fy - h / 2
            )
            self._widths[label] = w
            self.move(label, lx, max(0, min(ly, self._preview_height - h)))
        diameter = round(CENTER_RADIUS * 2 * scale)
        self.center.set_size_request(diameter, diameter)
        self.move(self.center, cx - diameter / 2, cy - diameter / 2)

    def put(self, child, x, y):
        self.append(child)
        self._positions[child] = (x, y)

    def move(self, child, x, y):
        self._positions[child] = (x, y)

    def get_child_position(self, child):
        return self._positions[child]

    def do_get_request_mode(self):
        return Gtk.SizeRequestMode.HEIGHT_FOR_WIDTH

    def do_measure(self, orientation, for_size):
        if orientation == Gtk.Orientation.HORIZONTAL:
            return 0, 620, -1, -1
        # The height follows the scale the offered width gives; layout itself waits for size_allocate.
        height = round(2 * self._scene(for_size)[1]) if for_size > 0 else self._preview_height
        return height, height, -1, -1

    def do_size_allocate(self, width, height, baseline):
        self.layout_preview(width)
        for child, (x, y) in self._positions.items():
            cw = self._widths.get(child) or child.measure(Gtk.Orientation.HORIZONTAL, -1).natural
            ch = child.measure(Gtk.Orientation.VERTICAL, cw).natural
            child.allocate(cw, ch, -1, Gsk.Transform().translate(Graphene.Point().init(x, y)))

    def do_snapshot(self, snapshot):
        for child in self._positions:
            self.snapshot_child(child, snapshot)
