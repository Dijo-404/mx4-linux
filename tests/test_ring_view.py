"""Exercise native ring previews without presenting or running desktop actions."""

from time import monotonic
from types import SimpleNamespace
import math

import pytest

gi = pytest.importorskip("gi")
try:
    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
except ValueError as exc:
    pytest.skip(str(exc), allow_module_level=True)

from mx4_linux import ring
from mx4_linux.actions import default_config
from mx4_linux.gtk_support import Adw, Gdk, GLib, Gtk
from mx4_linux.ring_model import BUTTON_RADIUS, ORBIT_RADIUS, button_center


@pytest.fixture
def preview(monkeypatch):
    if not Gtk.init_check() or Gdk.Display.get_default() is None:
        pytest.skip("A graphical session is needed for native ring interaction tests")
    Adw.init()
    monkeypatch.setattr(ring, "Layer", None)
    selected, dismissed = [], []
    window = ring.ActionsRing(None, lambda *args: selected.append(args), lambda: dismissed.append(True))
    # Allocate native widgets for hit testing without taking desktop focus.
    monkeypatch.setattr(window, "present", lambda: None)
    settings = Gtk.Settings.get_default()
    original_motion = settings.get_property("gtk-enable-animations")
    settings.set_property("gtk-enable-animations", True)
    window.show_ring(default_config(), preview=True)
    window.allocate(ring.WIDTH, ring.HEIGHT, -1, None)
    window.mapped()  # Simulate map without presenting a desktop overlay.
    yield SimpleNamespace(window=window, selected=selected, dismissed=dismissed, settings=settings)
    settings.set_property("gtk-enable-animations", original_motion)
    window.hide_ring()
    window.unmapped()
    window.destroy()


def controllers(widget, kind):
    model = widget.observe_controllers()
    return [model.get_item(index) for index in range(model.get_n_items()) if isinstance(model.get_item(index), kind)]


def main_position(window, index):
    dx, dy = button_center(index)
    return ring.CENTER_X + dx * window.spread, ring.CENTER_Y + dy * window.spread


def placed(window, widget):
    """Allocated logical center; Gtk.Fixed.get_child_position reports 0, 0 here."""
    window.allocate(window.geometry.size(ring.WIDTH), window.geometry.size(ring.HEIGHT), -1, None)
    ok, bounds = widget.compute_bounds(window.labels)
    assert ok
    return window.geometry.logical(bounds.get_x() + bounds.get_width() / 2, bounds.get_y() + bounds.get_height() / 2)


def settle(window):
    for transition in window.transitions():
        transition.move(transition.target, animate=False)
    window.apply_frame(monotonic())


def show_group(preview, *, held=False):
    config = default_config()
    config["ring_groups"] = {"2": ["copy", "paste"]}
    preview.window.show_ring(config, held=held, preview=True)
    settle(preview.window)
    return preview.window


def output_bounds(window, widget):
    """Read allocated surface coordinates, including the translated ring origin."""
    ok, bounds = widget.compute_bounds(window.surface)
    assert ok
    return bounds


def place_on_output(window, monkeypatch, scale, pointer, *, groups=False):
    config = default_config() | {"ring_scale": scale}
    if groups:
        config["ring_groups"] = {str(slot): list(config["actions"])[:6] for slot in range(8)}
    window.show_ring(config, preview=True)
    monitors, anchors, margins = [], [], []
    monkeypatch.setattr(
        ring,
        "Layer",
        SimpleNamespace(
            set_keyboard_mode=lambda *_: None,
            set_monitor=lambda _window, monitor: monitors.append(monitor),
            set_anchor=lambda _window, edge, value: anchors.append((edge, value)),
            set_margin=lambda _window, edge, value: margins.append((edge, value)),
            KeyboardMode=SimpleNamespace(EXCLUSIVE=1, NONE=0),
            Edge=SimpleNamespace(LEFT=0, TOP=1, RIGHT=2, BOTTOM=3),
        ),
    )
    # Monitor geometry is global; pointer enter and child allocations are local.
    monitor = SimpleNamespace(get_geometry=lambda: SimpleNamespace(x=1920, y=-300, width=1440, height=900))
    window.overlay_supported = True
    window.present_at_pointer(monitor, *pointer)
    settle(window)
    window.allocate(1440, 900, -1, None)
    return SimpleNamespace(monitor=monitor, monitors=monitors, anchors=anchors, margins=margins)


OUTPUT_CORNERS = [(0, 0), (1439, 0), (0, 899), (1439, 899)]


@pytest.mark.parametrize("scale", [75, 100, 150])
@pytest.mark.parametrize("pointer", OUTPUT_CORNERS)
def test_corner_placement_clamps_visible_faces_and_hits_their_allocated_centers(preview, monkeypatch, scale, pointer):
    window = preview.window
    placed_output = place_on_output(window, monkeypatch, scale, pointer)
    assert placed_output.monitors == [placed_output.monitor]
    assert sorted(placed_output.anchors) == [(edge, True) for edge in range(4)]
    assert sorted(placed_output.margins) == [(edge, 0) for edge in range(4)]
    assert window.get_resizable()
    assert (window.get_width(), window.get_height()) == (1440, 900)
    center = output_bounds(window, window.close_button)
    radius = 96 * scale / 100
    expected = (radius if pointer[0] == 0 else 1440 - radius, radius if pointer[1] == 0 else 900 - radius)
    assert (center.get_x() + center.get_width() / 2, center.get_y() + center.get_height() / 2) == pytest.approx(
        expected, abs=1
    )
    for index, button in enumerate(window.buttons):
        bounds = output_bounds(window, button)
        assert 0 <= bounds.get_x() <= 1440 - bounds.get_width()
        assert 0 <= bounds.get_y() <= 900 - bounds.get_height()
        x = bounds.get_x() + bounds.get_width() / 2
        y = bounds.get_y() + bounds.get_height() / 2
        assert window.pointer_target(x, y) == ("root", index)
        window.pointer_motion(None, x, y)
        assert window.state.selected == index
        settle(window)
        window.allocate(1440, 900, -1, None)
        callout = output_bounds(window, window.callout)
        # Fractional CSS padding at 75%/150% rounds by up to half a pixel.
        assert -1 <= callout.get_x() <= 1440 - callout.get_width() + 1
        assert -1 <= callout.get_y() <= 900 - callout.get_height() + 1
    window.pointer_click(None, 1, x, y)
    assert preview.selected == [(window.config["ring"][7], True)]
    assert not preview.dismissed


@pytest.mark.parametrize("pointer", OUTPUT_CORNERS)
def test_full_output_background_right_click_closes_beyond_the_old_popup(preview, monkeypatch, pointer):
    window = preview.window
    place_on_output(window, monkeypatch, 100, pointer)
    # Each location lies beyond the previous 780 x 440 input surface.
    coordinate = (800, 500)
    assert window.pointer_target(*coordinate) is None
    gestures = [gesture for gesture in controllers(window.surface, Gtk.GestureClick) if gesture.get_button() == 3]
    gestures[0].emit("pressed", 1, *coordinate)
    assert preview.dismissed == [True]
    assert not preview.selected


@pytest.mark.parametrize("scale", [75, 100, 150])
@pytest.mark.parametrize("pointer", OUTPUT_CORNERS)
def test_every_six_action_group_stays_visible_and_clickable_at_output_corners(preview, monkeypatch, scale, pointer):
    window = preview.window
    place_on_output(window, monkeypatch, scale, pointer, groups=True)
    for slot in range(8):
        window.commit(slot)
        settle(window)
        window.allocate(1440, 900, -1, None)
        assert len(window.children) == 6
        for index, button in enumerate(window.child_buttons):
            bounds = output_bounds(window, button)
            assert 0 <= bounds.get_x() <= 1440 - bounds.get_width()
            assert 0 <= bounds.get_y() <= 900 - bounds.get_height()
            x = bounds.get_x() + bounds.get_width() / 2
            y = bounds.get_y() + bounds.get_height() / 2
            assert window.pointer_target(x, y) == ("child", index)
            window.pointer_motion(None, x, y)
            assert window.child_selected == index
            settle(window)
            window.allocate(1440, 900, -1, None)
            callout = output_bounds(window, window.callout)
            assert -1 <= callout.get_x() <= 1440 - callout.get_width() + 1
            assert -1 <= callout.get_y() <= 900 - callout.get_height() + 1
            window.secondary_press(None, 1, x, y)
            assert window.state.visible and not preview.dismissed
    window.pointer_click(None, 1, x, y)
    assert preview.selected == [(window.config["ring_groups"]["7"][5], True)]
    assert not preview.dismissed


def test_pointer_timeout_replaces_previous_corner_origin_with_centered_fallback(preview, monkeypatch):
    window = preview.window
    placed_output = place_on_output(window, monkeypatch, 150, (0, 0))
    display = Gdk.Display.get_default()
    monkeypatch.setattr(
        ring.Gdk.Display,
        "get_default",
        lambda: SimpleNamespace(
            get_monitors=lambda: SimpleNamespace(get_item=lambda _index: placed_output.monitor), flush=display.flush
        ),
    )
    window.present_at_pointer()
    settle(window)
    window.allocate(1440, 900, -1, None)
    bounds = output_bounds(window, window.close_button)
    assert (bounds.get_x() + bounds.get_width() / 2, bounds.get_y() + bounds.get_height() / 2) == pytest.approx(
        (720, 450), abs=1
    )
    assert window.pointer_target(720, 450) == ("center", None)


def test_reopening_as_toplevel_resets_previous_output_origin_and_scale(preview, monkeypatch):
    window = preview.window
    place_on_output(window, monkeypatch, 150, (1439, 899))
    window.overlay_supported = False
    window.show_ring(default_config() | {"ring_scale": 75}, preview=True)
    settle(window)
    window.allocate(window.geometry.size(ring.WIDTH), window.geometry.size(ring.HEIGHT), -1, None)
    assert window._layout_origin == (0, 0)
    assert window._layout_size is None
    for index, button in enumerate(window.buttons):
        bounds = output_bounds(window, button)
        x = bounds.get_x() + bounds.get_width() / 2
        y = bounds.get_y() + bounds.get_height() / 2
        assert (x, y) == pytest.approx(window.geometry.point(*main_position(window, index)), abs=1)
        assert window.pointer_target(x, y) == ("root", index)


def test_pointer_capture_selects_only_the_painted_circular_button(preview):
    window = preview.window
    gestures = [gesture for gesture in controllers(window.surface, Gtk.GestureClick) if gesture.get_button() == 1]
    assert len(gestures) == 1
    assert gestures[0].get_propagation_phase() == Gtk.PropagationPhase.CAPTURE
    window.pointer_click(None, 1, *main_position(window, 0))
    window.buttons[1].emit("clicked")  # A stale native activation must not run another action.
    assert preview.selected == [("overview", True)]
    assert not preview.dismissed


def test_corner_of_native_button_allocation_cannot_run_an_action(preview):
    window = preview.window
    x, y = main_position(window, 0)
    window.pointer_click(None, 1, x + BUTTON_RADIUS, y + BUTTON_RADIUS)
    assert preview.dismissed == [True]
    assert not preview.selected


@pytest.mark.parametrize("coordinate", [(0, 0), (ring.CENTER_X, ring.CENTER_Y), (ring.WIDTH - 1, ring.HEIGHT - 1)])
def test_right_click_on_background_or_close_dot_dismisses_without_selecting(preview, coordinate):
    window = preview.window
    gestures = [gesture for gesture in controllers(window.surface, Gtk.GestureClick) if gesture.get_button() == 3]
    assert len(gestures) == 1
    assert gestures[0].get_propagation_phase() == Gtk.PropagationPhase.CAPTURE
    gestures[0].emit("pressed", 1, *coordinate)
    window.secondary_press(None, 1, *coordinate)
    assert preview.dismissed == [True]
    assert not preview.selected
    assert not window.state.visible


@pytest.mark.parametrize("scale", [75, 100, 150])
def test_right_click_preserves_action_circle_but_dismisses_its_square_corner(preview, scale):
    window = preview.window
    window.show_ring(default_config() | {"ring_scale": scale}, preview=True)
    settle(window)
    x, y = main_position(window, 0)
    window.secondary_press(None, 1, *window.geometry.point(x, y))
    assert window.state.visible and not preview.dismissed
    assert not preview.selected
    window.secondary_press(None, 1, *window.geometry.point(x + BUTTON_RADIUS, y + BUTTON_RADIUS))
    assert preview.dismissed == [True]
    assert not preview.selected


def test_right_click_on_group_parent_or_child_does_not_run_or_close(preview):
    window = show_group(preview)
    window.commit(2)
    settle(window)
    for coordinate in [main_position(window, 2), window.child_positions[1]]:
        window.secondary_press(None, 1, *coordinate)
        assert window.state.visible and window.group_slot == 2
        assert not preview.dismissed and not preview.selected
    window.secondary_press(None, 1, ring.CENTER_X, ring.CENTER_Y - ring.CHILD_ORBIT)
    assert preview.dismissed == [True]
    assert not preview.selected


def test_right_click_outside_cancels_captured_primary_press(preview):
    window = preview.window
    x, y = main_position(window, 0)
    window.pointer_press(None, 1, x, y)
    assert window.buttons[0].has_css_class("pressed")
    window.secondary_press(None, 1, 0, 0)
    window.pointer_click(object(), 1, x, y)
    window.buttons[0].emit("clicked")
    assert window._primary_start is None
    assert not window.buttons[0].has_css_class("pressed")
    assert preview.dismissed == [True]
    assert not preview.selected


def test_native_faces_have_the_same_diameter_as_pointer_hit_geometry(preview):
    for button in preview.window.buttons:
        assert button.get_width() == BUTTON_RADIUS * 2
        assert button.get_height() == BUTTON_RADIUS * 2
    assert preview.window.close_button.get_width() == ring.CENTER_RADIUS * 2
    assert preview.window.close_button.get_height() == ring.CENTER_RADIUS * 2


def test_open_group_fans_children_on_an_outer_arc_and_leaves_them_unlabeled(preview):
    window = preview.window
    config = default_config()
    config["ring_groups"] = {"2": list(config["actions"])[:6]}
    window.show_ring(config, preview=True)
    settle(window)
    window.pointer_motion(None, *main_position(window, 2))
    settle(window)
    assert window.callout.get_opacity() == 0
    angles = [math.atan2(x - ring.CENTER_X, ring.CENTER_Y - y) for x, y in window.child_positions]
    for (x, y), angle in zip(window.child_positions, angles):
        assert math.hypot(x - ring.CENTER_X, y - ring.CENTER_Y) == pytest.approx(ring.CHILD_ORBIT)
    assert sum(angles) / len(angles) == pytest.approx(math.pi / 2)  # Centered on the parent at three o'clock.
    assert all(b - a == pytest.approx(ring.CHILD_SPACING) for a, b in zip(angles, angles[1:]))


def test_ring_has_no_bottom_instruction_bar(preview):
    window = preview.window
    assert not hasattr(window, "instructions")
    assert window.key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert preview.dismissed == [True]


def test_repeated_show_cancels_old_pointer_placement_before_presenting(preview, monkeypatch):
    window = preview.window
    locators, presented = [], []

    def locate(locator):
        locator.active = True
        locators.append(locator)

    monkeypatch.setattr(ring.PointerLocator, "locate", locate)
    monkeypatch.setattr(
        ring,
        "Layer",
        SimpleNamespace(
            set_keyboard_mode=lambda *_: None,
            set_monitor=lambda *_: None,
            set_anchor=lambda *_: None,
            set_margin=lambda *_: None,
            KeyboardMode=SimpleNamespace(EXCLUSIVE=1),
            Edge=SimpleNamespace(LEFT=0, TOP=1, RIGHT=2, BOTTOM=3),
        ),
    )
    monkeypatch.setattr(window, "present", lambda: presented.append(True))
    window.overlay_supported = True
    window.show_ring(default_config(), preview=True)
    window.show_ring(default_config(), preview=True)
    assert not locators[0].active and locators[1].active
    locators[0]._entered(None, 1, 2, object())
    assert not presented
    assert window._pointer_locator is locators[1]
    locators[1]._expired()
    assert presented == [True]
    assert window._pointer_locator is None


def test_dismissing_pending_pointer_placement_cannot_reopen_ring(preview, monkeypatch):
    window = preview.window
    locator = ring.PointerLocator(window.present_at_pointer)
    locator.active = True
    window._pointer_locator = locator
    presented = []
    monkeypatch.setattr(window, "present", lambda: presented.append(True))
    window.dismiss()
    locator._entered(None, 1, 2, object())
    locator._expired()
    assert not presented
    assert preview.dismissed == [True]
    assert window._pointer_locator is None


def test_native_action_button_runs_once_in_preview(preview):
    window = preview.window
    window.buttons[3].emit("clicked")
    window.buttons[3].emit("clicked")
    assert preview.selected == [("workspace-next", True)]
    assert not window.state.visible


@pytest.mark.parametrize("coordinate", [(ring.CENTER_X, ring.CENTER_Y), (0, 0)])
def test_center_and_outside_clicks_dismiss_without_selecting(preview, coordinate):
    preview.window.pointer_click(None, 1, *coordinate)
    assert preview.dismissed == [True]
    assert not preview.selected


def test_arrows_keep_native_focus_with_highlight_and_enter_uses_it(preview):
    window = preview.window
    keys = controllers(window, Gtk.EventControllerKey)
    assert keys
    assert all(controller.get_propagation_phase() == Gtk.PropagationPhase.CAPTURE for controller in keys)
    window.buttons[2].grab_focus()
    assert window.state.selected == 2
    assert window.key_pressed(None, Gdk.KEY_Right, 0, 0)
    assert window.state.selected == 3
    assert window.get_focus() == window.buttons[3]
    assert window.buttons[3].has_css_class("selected")
    assert not window.buttons[2].has_css_class("selected")
    assert window.callout_label.get_text() == "Next workspace"
    window.key_pressed(None, Gdk.KEY_Return, 0, 0)
    assert preview.selected == [("workspace-next", True)]


def test_hover_opens_group_and_keeps_parent_action_inert(preview):
    window = show_group(preview)
    window.pointer_motion(None, *main_position(window, 2))
    assert window.group_slot == 2
    assert window.children == ["copy", "paste"]
    assert len(window.child_positions) == 2
    assert not window.child_buttons[2].get_visible()
    assert window.buttons[2].get_tooltip_text().endswith("Open action group")
    assert not preview.selected
    settle(window)
    window.pointer_motion(None, *window.child_positions[1])
    assert window.child_selected == 1
    assert window.callout_label.get_text() == "Paste"
    assert not preview.selected


@pytest.mark.parametrize("scale", [75, 100, 150])
def test_straight_walk_to_a_child_at_an_edge_keeps_the_group_open(preview, monkeypatch, scale):
    window = preview.window
    place_on_output(window, monkeypatch, scale, (1439, 450), groups=True)
    crossed = 0
    for slot in range(8):
        window.commit(slot)
        settle(window)
        start = window.geometry.point(*main_position(window, slot))
        for index, child in enumerate(list(window.child_positions)):
            end = window.geometry.point(*child)
            for step in range(21):
                x, y = (a + (b - a) * step / 20 + origin for a, b, origin in zip(start, end, window._layout_origin))
                crossed += window.pointer_target(x, y) not in (None, ("center", None), ("root", slot), ("child", index))
                window.pointer_motion(None, x, y)
            assert window.group_slot == slot and window.child_selected == index
            assert window.pointer_target(x, y) == ("child", index)
    assert crossed  # The walks really pass over other faces.
    window.pointer_click(None, 1, x, y)
    assert preview.selected == [(window.config["ring_groups"]["7"][5], True)]


def test_resting_on_another_face_switches_or_closes_the_group(preview):
    window = preview.window
    config = default_config() | {"ring_groups": {"2": ["copy", "paste"], "3": ["copy"]}}
    window.show_ring(config, preview=True)
    settle(window)

    def rest():
        assert window._dwell_id
        while window._dwell_id:
            GLib.MainContext.default().iteration(True)

    window.pointer_motion(None, *main_position(window, 2))
    window.pointer_motion(None, *main_position(window, 3))
    assert window.group_slot == 2
    rest()
    assert window.group_slot == window.state.selected == 3
    window.pointer_motion(None, *main_position(window, 4))
    assert window.group_slot == 3
    rest()
    assert window.group_slot is None and window.state.selected == 4


@pytest.mark.parametrize(
    "interrupt",
    [
        lambda window: window.pointer_motion(None, *main_position(window, 2)),
        lambda window: window.pointer_leave(),
        lambda window: window.pointer_press(None, 1, *main_position(window, 4)),
        lambda window: window.hide_ring(),
    ],
)
def test_group_dwell_is_cancelled_when_the_pointer_moves_on(preview, interrupt):
    window = show_group(preview)
    window.pointer_motion(None, *main_position(window, 2))
    window.pointer_motion(None, *main_position(window, 4))
    assert window._dwell_id
    interrupt(window)
    assert not window._dwell_id


def test_clicking_another_face_during_the_dwell_acts_at_once(preview):
    window = show_group(preview)
    window.pointer_motion(None, *main_position(window, 2))
    window.pointer_motion(None, *main_position(window, 4))
    window.pointer_press(None, 1, *main_position(window, 4))
    window.pointer_click(None, 1, *main_position(window, 4))
    assert preview.selected == [(window.config["ring"][4], True)]


def test_center_jitter_keeps_the_keyboard_selected_action(preview):
    window = preview.window
    window.pointer_motion(None, ring.CENTER_X, ring.CENTER_Y)
    window.key_pressed(None, Gdk.KEY_Right, 0, 0)
    window.key_pressed(None, Gdk.KEY_Right, 0, 0)
    window.pointer_motion(None, ring.CENTER_X + 1, ring.CENTER_Y)
    window.pointer_leave()
    assert window.state.selected == 1
    window.key_pressed(None, Gdk.KEY_Return, 0, 0)
    assert preview.selected == [(window.config["ring"][1], True)]


def test_center_jitter_keeps_the_keyboard_selected_child(preview):
    window = show_group(preview)
    window.commit(2)
    settle(window)
    window.key_pressed(None, Gdk.KEY_Right, 0, 0)
    window.pointer_motion(None, ring.CENTER_X + 1, ring.CENTER_Y)
    assert window.child_selected == 1
    window.key_pressed(None, Gdk.KEY_Return, 0, 0)
    assert preview.selected == [("paste", True)]


def test_jitter_after_escaping_a_hovered_child_keeps_the_parent_selected(preview):
    window = show_group(preview)
    window.commit(2)
    settle(window)
    x, y = window.child_positions[1]
    window.pointer_motion(None, x, y)
    window.key_pressed(None, Gdk.KEY_Escape, 0, 0)
    window.pointer_motion(None, x + 1, y)
    assert window.state.selected == 2


def test_clicking_group_parent_during_entry_cannot_run_collapsed_child(preview):
    window = show_group(preview)
    parent = main_position(window, 2)
    window.pointer_motion(None, *parent)
    window.group_reveal.move(0, animate=False)
    window.apply_frame(monotonic())
    window.pointer_click(None, 1, *parent)
    assert window.state.visible and window.group_slot == 2
    assert window.child_selected == 0
    assert not preview.selected
    window.group_reveal.move(1, animate=False)
    window.apply_frame(monotonic())
    window.pointer_click(None, 1, *window.child_positions[1])
    assert preview.selected == [("paste", True)]


@pytest.mark.parametrize("selection", ["click", "number", "enter", "native"])
def test_group_child_selection_runs_exactly_once(preview, selection):
    window = show_group(preview)
    window.commit(2)
    assert window.get_focus() == window.child_buttons[0]
    assert window.child_selected == 0
    assert not preview.selected
    settle(window)
    if selection == "click":
        window.pointer_click(None, 1, *window.child_positions[1])
    elif selection == "number":
        window.key_pressed(None, Gdk.KEY_2, 0, 0)
    elif selection == "enter":
        window.key_pressed(None, Gdk.KEY_Down, 0, 0)
        assert window.get_focus() == window.child_buttons[1]
        window.key_pressed(None, Gdk.KEY_Return, 0, 0)
    else:
        window.child_buttons[1].emit("clicked")
    window.child_buttons[1].emit("clicked")
    assert preview.selected == [("paste", True)]
    assert not window.state.visible


def test_held_group_parent_release_latches_without_running_an_action(preview):
    window = show_group(preview, held=True)
    window.motion(100, 0)
    assert window.state.selected == 2
    window.release_button()
    assert window.state.visible and not window.state.held
    assert window.group_slot == 2 and window.child_selected == 0
    assert not preview.selected
    window.key_pressed(None, Gdk.KEY_Return, 0, 0)
    assert preview.selected == [("copy", True)]


@pytest.mark.parametrize("back_key", [Gdk.KEY_Escape, Gdk.KEY_BackSpace])
def test_escape_returns_to_group_parent_then_closes(preview, back_key):
    window = show_group(preview)
    window.commit(2)
    window.key_pressed(None, back_key, 0, 0)
    assert window.state.visible and window.group_slot is None
    assert window.state.selected == 2
    assert window.get_focus() == window.buttons[2]
    assert not window.child_positions
    # Closing children shrink away in place but can no longer be hit.
    assert not any(button.get_visible() and button.get_can_target() for button in window.child_buttons)
    settle(window)
    assert not any(button.get_visible() for button in window.child_buttons)
    window.key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert preview.dismissed == [True]
    assert not preview.selected


def test_escape_and_cleanup_never_commit_an_action(preview):
    window = show_group(preview, held=True)
    window.motion(100, 0)
    window.key_pressed(None, Gdk.KEY_Escape, 0, 0)
    window.release_button()
    window.hide_ring()
    assert preview.dismissed == [True]
    assert not preview.selected
    assert window.group_slot is None
    assert window.tick_id == 0


@pytest.mark.parametrize("key", [Gdk.KEY_Return, Gdk.KEY_space])
def test_keyboard_activation_of_center_close_never_runs_selected_action(preview, key):
    window = preview.window
    window.buttons[3].grab_focus()
    window.close_button.grab_focus()
    assert window.get_focus() == window.close_button
    handled = window.key_pressed(None, key, 0, 0)
    if not handled:  # GTK activates the focused native button after capture.
        window.close_button.emit("clicked")
    assert preview.dismissed == [True]
    assert not preview.selected


def test_reduced_motion_snaps_all_transitions_and_reopen_leaves_no_tick(preview):
    window = show_group(preview)
    window.commit(2)
    assert window.tick_id
    preview.settings.set_property("gtk-enable-animations", False)
    assert window.tick_id == 0
    assert window.surface.get_opacity() == 1
    assert window.spread == 1
    for transition in window.transitions():
        assert not transition.active()
        assert transition.value() == transition.target
    assert all(window.child_buttons[index].get_opacity() == 1 for index in range(2))
    window.show_ring(default_config(), preview=True)
    assert window.tick_id == 0
    assert window.surface.get_opacity() == 1
    assert window.group_slot is None
    assert not window.child_positions


def test_unshown_popup_has_no_global_settings_handler_and_unmap_releases_it(preview):
    window = ring.ActionsRing(None, lambda *_: None, lambda: None)
    settings = preview.settings
    try:
        assert window._settings_handler == 0
        window.mapped()
        handler = window._settings_handler
        assert handler and settings.handler_is_connected(handler)
        window.mapped()
        assert window._settings_handler == handler
        window.unmapped()
        assert window._settings_handler == 0
        assert not settings.handler_is_connected(handler)
    finally:
        window.unmapped()
        window.destroy()


def test_group_accessibility_does_not_leave_expandable_state_on_regular_actions(preview):
    window = show_group(preview)
    assert Gtk.test_accessible_has_state(window.buttons[2], Gtk.AccessibleState.EXPANDED)
    assert not Gtk.test_accessible_has_state(window.buttons[0], Gtk.AccessibleState.EXPANDED)
    window.commit(2)
    window.show_ring(default_config(), preview=True)
    assert not Gtk.test_accessible_has_state(window.buttons[2], Gtk.AccessibleState.EXPANDED)


@pytest.mark.parametrize("coordinates", [(float("nan"), 0), (0, float("inf"))])
def test_nonfinite_child_pointer_coordinates_never_select(preview, coordinates):
    window = show_group(preview)
    window.commit(2)
    settle(window)
    assert window.child_at(*coordinates) is None
    assert not preview.selected


def test_finite_group_animation_stops_after_all_transitions_finish(preview, monkeypatch):
    window = show_group(preview)
    window.commit(2)
    assert window.tick_id
    deadline = max(t.started + t.duration for t in window.transitions()) + 0.01
    monkeypatch.setattr(ring, "monotonic", lambda: deadline)
    window.stop_animation()  # The unmapped fixture has no frame clock to invoke the registered callback.
    assert window.tick(None, None) is False
    assert window.tick_id == 0
    assert window.group_reveal.value(deadline) == 1
    assert window.child_positions[0] != window.child_positions[1]


@pytest.mark.parametrize("scale", [75, 100, 150])
def test_scaled_faces_hit_geometry_and_motion_share_logical_space(preview, scale):
    window = preview.window
    config = default_config() | {"ring_scale": scale, "ring_motion_gain": 1, "ring_deadzone": 50}
    window.show_ring(config, preview=True)
    settle(window)
    window.allocate(round(ring.WIDTH * scale / 100), round(ring.HEIGHT * scale / 100), -1, None)
    for button in window.buttons:
        assert button.get_width() == round(BUTTON_RADIUS * 2 * scale / 100)
    x, y = window.geometry.point(ring.CENTER_X, ring.CENTER_Y - ORBIT_RADIUS)
    window.pointer_motion(None, x, y)
    assert window.state.selected == 0
    window.pointer_click(None, 1, x, y)
    assert preview.selected == [("overview", True)]


def adjustment_config():
    config = default_config()
    config["actions"]["copy"]["adjustment"] = {
        "increase": [{"type": "text", "text": "+"}],
        "decrease": [{"type": "text", "text": "-"}],
    }
    config["ring"][0] = "copy"
    return config


def test_scroll_uses_fresh_circle_hit_and_keeps_ring_open(preview):
    window = preview.window
    adjusted = []
    window.on_adjusted = lambda *args: adjusted.append(args) or True
    window.show_ring(adjustment_config(), preview=False)
    settle(window)
    x, y = main_position(window, 0)
    assert window.adjust_at(x, y, 0, -1)
    assert adjusted == [("copy", "increase", False)]
    assert window.state.visible and not preview.selected
    assert not window.adjust_at(x + 26, y + 26, 0, 1)
    assert not window.adjust_at(0, 0, 0, 1)
    assert not window.adjust_at(x, y, 0, float("nan"))
    assert not window.adjust_at(x, y, 0, 0)
    assert "Scroll to adjust" in window.buttons[0].get_tooltip_text()


def test_scroll_child_requires_revealed_nonoverlap_and_preview_is_inert(preview):
    window = preview.window
    adjusted = []
    window.on_adjusted = lambda *args: adjusted.append(args) or True
    config = adjustment_config()
    config["ring_groups"] = {"2": ["copy", "paste"]}
    window.show_ring(config, preview=False)
    settle(window)
    window.commit(2)
    window.group_reveal.move(0, animate=False)
    window.apply_frame(monotonic())
    assert not window.adjust_at(*window.child_positions[0], 0, -1)
    window.group_reveal.move(1, animate=False)
    settle(window)
    assert window.adjust_at(*window.child_positions[0], 1, 0)
    assert adjusted == [("copy", "increase", False)]
    window.show_ring(config, preview=True)
    settle(window)
    assert not window.adjust_at(*main_position(window, 0), 0, -1)
    assert len(adjusted) == 1


def test_adjusted_hold_release_latches_and_next_open_restores_normal_release(preview):
    window = preview.window
    window.on_adjusted = lambda *_: True
    window.show_ring(adjustment_config(), held=True, preview=False)
    settle(window)
    window.motion(0, -100)
    assert window.adjust_at(*main_position(window, 0), 0, -1)
    window.release_button()
    assert window.state.visible and not window.state.held
    assert not preview.selected
    window.show_ring(adjustment_config(), held=True, preview=False)
    window.motion(0, -100)
    window.release_button()
    assert preview.selected == [("copy", False)]


@pytest.mark.parametrize("scale", [75, 150])
def test_scaled_group_heading_and_faces_fit_allocation(preview, scale):
    window = preview.window
    config = default_config() | {"ring_scale": scale, "ring_groups": {"2": list(default_config()["actions"])[:6]}}
    window.show_ring(config, preview=True)
    settle(window)
    window.commit(2)
    settle(window)
    window.update_labels()
    width, height = window.geometry.size(ring.WIDTH), window.geometry.size(ring.HEIGHT)
    window.allocate(width, height, -1, None)
    for child in [window.callout, window.close_button] + window.child_buttons:
        ok, bounds = child.compute_bounds(child.get_parent())
        assert ok and bounds.get_x() >= 0 and bounds.get_y() >= 0
        assert bounds.get_x() + bounds.get_width() <= width
        assert bounds.get_y() + bounds.get_height() <= height


def test_emerging_child_face_cannot_scroll_an_underlying_root(preview):
    window = preview.window
    config = adjustment_config()
    config["ring"][2] = "copy"
    config["ring_groups"] = {"0": ["paste"]}
    window.on_adjusted = lambda *_: pytest.fail("Overlapping painted child must remain inert")
    window.show_ring(config, preview=False)
    settle(window)
    window.commit(0)
    position = main_position(window, 2)
    window.child_positions = [position]
    assert window.child_at(*position) is None
    assert not window.adjust_at(*position, 0, -1)


def test_fallback_resume_does_not_request_another_gtk_activation(preview, monkeypatch):
    from unittest.mock import Mock

    window = preview.window
    present = Mock()
    monkeypatch.setattr(window, "present", present)
    window.yield_keyboard()
    window.resume_keyboard()
    present.assert_not_called()  # Controller already restored the exact popup through Niri.
    assert not window._keyboard_yielded


@pytest.mark.parametrize("scale", [75, 100, 150])
def test_primary_horizontal_drag_pins_root_suppresses_release_and_scales(preview, scale):
    window = preview.window
    adjusted = []
    window.on_adjusted = lambda *args: adjusted.append(args) or True
    window.show_ring(adjustment_config() | {"ring_scale": scale}, preview=False)
    settle(window)
    x, y = window.geometry.point(*main_position(window, 0))
    window.pointer_press(None, 1, x, y)
    window.pointer_drag(None, 22 * scale / 100, 2 * scale / 100)
    window.pointer_motion(None, *window.geometry.point(*main_position(window, 2)))
    window.pointer_drag(None, 10 * scale / 100, 0)
    window.pointer_click(None, 1, x + 10 * scale / 100, y)
    assert adjusted == [("copy", "increase", False), ("copy", "increase", False), ("copy", "decrease", False)]
    assert window.state.visible and not preview.selected


def test_below_threshold_primary_motion_retains_one_click(preview):
    window = preview.window
    window.show_ring(adjustment_config(), preview=False)
    settle(window)
    window.on_adjusted = lambda *_: pytest.fail("Below threshold is an ordinary click")
    x, y = main_position(window, 0)
    window.pointer_press(None, 1, x, y)
    window.pointer_drag(None, 9, 2)
    window.pointer_click(None, 1, x + 9, y + 2)
    window.buttons[0].emit("clicked")
    assert preview.selected == [("copy", False)]


def test_failed_drag_and_reversal_never_run_main_and_reopen_resets(preview):
    window = preview.window
    window.show_ring(adjustment_config(), preview=False)
    settle(window)
    window.on_adjusted = lambda *_: False
    x, y = main_position(window, 0)
    window.pointer_press(None, 1, x, y)
    window.pointer_drag(None, 30, 0)
    window.pointer_drag(None, 0, 0)
    window.pointer_click(None, 1, x, y)
    assert not preview.selected and window.state.visible
    window.hide_ring()
    window.show_ring(adjustment_config(), preview=False)
    settle(window)
    window.pointer_click(None, 1, *main_position(window, 0))
    assert preview.selected == [("copy", False)]


def test_child_drag_keeps_group_and_initial_action_across_hover_and_leave(preview):
    window = preview.window
    config = adjustment_config() | {"ring_groups": {"2": ["copy", "paste"]}}
    window.show_ring(config, preview=False)
    settle(window)
    window.commit(2)
    settle(window)
    adjusted = []
    window.on_adjusted = lambda *args: adjusted.append(args) or True
    x, y = window.child_positions[0]
    window.pointer_press(None, 1, x, y)
    window.pointer_drag(None, -22, 0)
    window.pointer_motion(None, *main_position(window, 6))
    window.pointer_leave(None)
    assert window.group_slot == 2
    window.pointer_click(None, 1, x - 22, y)
    assert adjusted == [("copy", "decrease", False), ("copy", "decrease", False)]
    assert not preview.selected and window.state.visible


def test_drag_preview_gap_group_head_emerging_and_nonfinite_are_inert(preview):
    window = preview.window
    config = adjustment_config() | {"ring_groups": {"2": ["copy", "paste"]}}
    window.on_adjusted = lambda *_: pytest.fail("Rejected drag cannot execute")
    for is_preview, where in [(True, 0), (False, 2), (False, None)]:
        window.show_ring(config, preview=is_preview)
        settle(window)
        x, y = main_position(window, where) if where is not None else (0, 0)
        window.pointer_press(None, 1, x, y)
        window.pointer_drag(None, 50, 0)
        window.cancel_pointer()
    window.show_ring(config, preview=False)
    settle(window)
    window.commit(2)
    window.group_reveal.move(0, animate=False)
    window.apply_frame(monotonic())
    window.pointer_press(None, 1, *window.child_positions[0])
    window.pointer_drag(None, 50, 0)
    window.cancel_pointer()
    window.pointer_press(None, 1, float("nan"), 0)
    window.pointer_drag(None, float("inf"), 0)
    assert not preview.selected


@pytest.mark.parametrize("start,end", [(None, 0), (1, 0), (0, None)])
def test_captured_click_needs_the_same_initial_painted_face(preview, start, end):
    window = preview.window
    settle(window)
    a = main_position(window, start) if start is not None else (0, 0)
    b = main_position(window, end) if end is not None else (0, 0)
    window.pointer_press(None, 1, *a)
    window.pointer_click(None, 1, *b)
    assert not preview.selected and window.state.visible


def test_cancelled_drag_and_late_native_release_are_inert(preview):
    window = preview.window
    window.on_adjusted = lambda *_: True
    window.show_ring(adjustment_config(), preview=False)
    settle(window)
    x, y = main_position(window, 0)
    window.pointer_press(None, 1, x, y)
    window.pointer_drag(None, 22, 0)
    window.cancel_pointer()
    window.pointer_click(object(), 1, x, y)
    window.buttons[0].emit("clicked")
    assert not preview.selected and window.state.visible


def test_switching_group_cancels_captured_child_before_more_adjustment(preview):
    window = preview.window
    config = adjustment_config() | {"ring_groups": {"2": ["copy"], "3": ["copy"]}}
    window.show_ring(config, preview=False)
    settle(window)
    window.commit(2)
    settle(window)
    adjusted = []
    window.on_adjusted = lambda *args: adjusted.append(args) or True
    window.pointer_press(None, 1, *window.child_positions[0])
    window.pointer_drag(None, 10, 0)
    window.open_group(3)
    window.pointer_drag(None, 22, 0)
    assert adjusted == [("copy", "increase", False)]


@pytest.mark.parametrize("elapsed", [0, 0.03, 0.10, 0.22])
def test_opening_targets_are_visible_and_stay_at_their_final_positions(preview, elapsed):
    window = preview.window
    positions = [placed(window, button) for button in window.buttons]
    window.apply_frame(window.reveal.started + elapsed)
    assert window.surface.get_opacity() == 1
    for index, button in enumerate(window.buttons):
        dx, dy = button_center(index)
        x, y = ring.CENTER_X + dx, ring.CENTER_Y + dy
        assert window.pointer_target(x, y) == ("root", index)
        assert 0.72 <= button.get_opacity() <= 1
        assert placed(window, button) == pytest.approx(positions[index])
        assert placed(window, button) == pytest.approx((x, y), abs=1)  # Allocations are whole pixels.
    window.pointer_click(None, 1, ring.CENTER_X, ring.CENTER_Y - ORBIT_RADIUS)
    assert preview.selected == [("overview", True)]


def test_center_dot_is_red_only_while_nothing_would_be_chosen(preview):
    window = preview.window
    assert window.close_button.has_css_class("cancel")
    window.pointer_motion(None, *main_position(window, 0))
    assert not window.close_button.has_css_class("cancel")
    assert window.buttons[0].has_css_class("selected")
    window.pointer_motion(None, ring.CENTER_X, ring.CENTER_Y)
    assert window.close_button.has_css_class("cancel")
    window.key_pressed(None, Gdk.KEY_Left, 0, 0)
    assert window.state.selected is not None and not window.close_button.has_css_class("cancel")


def test_center_dot_is_red_off_the_faces_of_an_open_group(preview):
    window = show_group(preview)
    dot = window.close_button
    window.pointer_motion(None, *main_position(window, 2))
    assert window.group_slot == 2 and not dot.has_css_class("cancel")
    settle(window)
    for nothing in ((ring.CENTER_X, ring.CENTER_Y), (ring.CENTER_X, 30)):
        window.pointer_motion(None, *nothing)
        assert window.group_slot == 2 and dot.has_css_class("cancel")
        window.pointer_motion(None, *window.child_positions[1])
        assert not dot.has_css_class("cancel")


def test_captured_press_feedback_clears_on_cancel_and_never_moves_targets(preview):
    window = preview.window
    settle(window)
    position = main_position(window, 1)
    before = placed(window, window.buttons[1])
    window.pointer_press(None, 1, *position)
    assert window.buttons[1].has_css_class("pressed")
    window.apply_frame(monotonic())
    assert placed(window, window.buttons[1]) == pytest.approx(before)
    assert placed(window, window.buttons[1]) == pytest.approx(position, abs=1)
    assert window.pointer_target(*position) == ("root", 1)
    window.cancel_pointer()
    assert not window.buttons[1].has_css_class("pressed")
    assert not preview.selected


def test_held_motion_tracks_selection_and_hiding_stops_frames(preview):
    window = preview.window
    window.show_ring(default_config(), held=True, preview=True)
    window.motion(100, 0)
    assert window.state.selected == 2 and window.buttons[2].has_css_class("selected")
    assert window.state.x > 0
    window.hide_ring()
    assert not window.state.visible
    assert not window.tick_id


def test_child_selection_keeps_its_group_parent_filled(preview):
    window = show_group(preview)
    window.commit(2)
    settle(window)
    window.focus_child(1)
    assert window.state.selected == 2
    assert window.buttons[2].has_css_class("selected") and window.child_buttons[1].has_css_class("selected")
    window.key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert window.state.selected == 2 and window.buttons[2].has_css_class("selected")


def test_opening_faces_burst_from_the_center_while_hit_regions_stay_final(preview):
    window = preview.window
    start = window.reveal.started
    window.apply_frame(start)
    for index, button in enumerate(window.buttons):
        dx, dy = button_center(index)
        assert window.labels.poses[button].shift == pytest.approx((-dx, -dy))
        assert window.pointer_target(ring.CENTER_X + dx, ring.CENTER_Y + dy) == ("root", index)
    window.apply_frame(start + ring.OPEN_DURATION)
    assert all(window.labels.poses[button].shift == pytest.approx((0, 0)) for button in window.buttons)


def test_choosing_flashes_the_face_collapses_then_hides_after_running(preview, monkeypatch):
    window = preview.window
    settle(window)
    window.pointer_click(None, 1, *main_position(window, 3))
    # The action is handed over at once; only the paint lingers, without input.
    assert preview.selected == [("workspace-next", True)]
    assert not window.state.visible and window._exiting
    assert window.buttons[3].has_css_class("chosen")
    start = window.exit.started
    window.apply_frame(start + ring.EXIT_DURATION / 2)
    dx, dy = button_center(3)
    shift = window.labels.poses[window.buttons[3]].shift
    assert 0 < shift[0] / -dx < 1 and 0 < shift[1] / -dy < 1
    assert not window.pointer_target(*main_position(window, 3))
    monkeypatch.setattr(ring, "monotonic", lambda: start + ring.EXIT_DURATION + 0.01)
    window.stop_animation()
    assert window.tick(None, None) is False
    assert not window._exiting and not window.get_visible()
    assert not window.buttons[3].has_css_class("chosen")


def test_reopening_during_the_collapse_hides_the_old_surface_until_placed(preview, monkeypatch):
    window = preview.window
    place_on_output(window, monkeypatch, 100, (1000, 600))
    monkeypatch.setattr(
        ring, "PointerLocator", lambda _ready: SimpleNamespace(locate=lambda: None, cancel=lambda: None)
    )
    window.dismiss()
    assert window._exiting
    visible = []
    monkeypatch.setattr(window, "set_visible", visible.append)
    window.show_ring(default_config(), preview=True)
    assert visible == [False] and window.state.visible
    assert not window._exiting and not window._presented


def test_reduced_motion_dismisses_without_a_collapse(preview):
    preview.settings.set_property("gtk-enable-animations", False)
    window = preview.window
    window.show_ring(default_config(), preview=True)
    window.dismiss()
    assert preview.dismissed == [True]
    assert not window._exiting and not window.tick_id


def test_labels_wait_before_fading_in_on_the_outward_side(preview):
    window = preview.window
    window.pointer_motion(None, *main_position(window, 2))
    assert window.callout_label.get_text() == window.config["actions"][window.config["ring"][2]]["label"]
    started = window.label_reveal.started
    assert started > monotonic() + ring.LABEL_DELAY / 2
    window.apply_frame(started - 0.01)
    assert window.callout.get_opacity() == 0
    window.apply_frame(started + ring.LABEL_FADE)
    assert window.callout.get_opacity() == 1
    window.allocate(ring.WIDTH, ring.HEIGHT, -1, None)
    ok, bounds = window.callout.compute_bounds(window.labels)
    face_x, face_y = main_position(window, 2)
    assert ok and bounds.get_x() >= face_x + BUTTON_RADIUS
    assert bounds.get_y() < face_y < bounds.get_y() + bounds.get_height()


def test_tick_paints_every_display_frame_and_stops_once_settled(preview, monkeypatch):
    window = preview.window
    start = window.reveal.started
    painted = []
    monkeypatch.setattr(window, "apply_frame", lambda now: painted.append(now))
    window.stop_animation()
    for elapsed in (0, 0.005, 0.010, 0.017):
        monkeypatch.setattr(ring, "monotonic", lambda elapsed=elapsed: start + elapsed)
        assert window.tick(None, None)
    assert painted == [start, start + 0.005, start + 0.010, start + 0.017]
    monkeypatch.setattr(ring, "monotonic", lambda: start + 5)
    assert not window.tick(None, None)
    assert painted[-1] == start + 5


@pytest.mark.parametrize("index", [6, 7])
def test_left_side_labels_end_before_their_face(preview, index):
    window = preview.window
    window.pointer_motion(None, *main_position(window, index))
    window.allocate(ring.WIDTH, ring.HEIGHT, -1, None)
    ok, bounds = window.callout.compute_bounds(window.labels)
    face_x, face_y = main_position(window, index)
    assert ok and bounds.get_width() > 0
    assert bounds.get_x() + bounds.get_width() <= face_x - BUTTON_RADIUS
    assert bounds.get_y() < face_y < bounds.get_y() + bounds.get_height()


def test_label_pill_is_allocated_its_full_text_width(preview):
    window = preview.window
    window.pointer_motion(None, *main_position(window, 3))
    window.allocate(ring.WIDTH, ring.HEIGHT, -1, None)
    label = window.callout_label
    assert label.get_layout().is_ellipsized() is False
    assert label.get_width() >= label.measure(Gtk.Orientation.HORIZONTAL, -1).natural


@pytest.mark.parametrize("scale", [75, 150])
def test_center_dot_carries_a_close_mark_that_scales(preview, scale):
    window = preview.window
    window.show_ring(default_config() | {"ring_scale": scale}, preview=True)
    assert window.dot_icon.get_icon_name() == "window-close-symbolic"
    assert window.dot_icon.get_pixel_size() == round(ring.DOT_ICON_SIZE * scale / 100)
    assert window.dot_icon.get_pixel_size() < window.geometry.size(ring.DOT_RADIUS * 2)


def test_input_passthrough_restores_full_input_when_none_is_rejected():
    regions = []

    class OldSurface:
        def set_input_region(self, region):
            if region is None:
                raise TypeError("Argument 1 does not allow None as a value")
            regions.append(region)

    fake = SimpleNamespace(get_surface=OldSurface)
    ring.ActionsRing.set_input_passthrough(fake, True)
    ring.ActionsRing.set_input_passthrough(fake, False)
    assert regions[0].is_empty()
    assert regions[1].contains_point(4000, 4000)
