// The picker's widgets (02-picker.md, "Layout"): the panel, the tiles, the
// "⋯" button and the URL line. Drawing only; picker.js decides what they
// do. Metrics follow the spec: panel padding 14 px, corner radius 16 px,
// tile padding 6 px, selection radius 12 px, hotkey text 10 px. All of these
// are CSS pixels, as styles and icon sizes take them; what an actor's own size
// and position take are stage pixels, themeScale() times as many.
import Clutter from 'gi://Clutter';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';
import {Backdrop} from './blur.js';
import {gicon} from './icons.js';
import {themeScale} from './menus.js';
import {KDE_NAME_PX, columns, fitEnd, place, rows, tileWidth} from './model.mjs';

export const PANEL_RADIUS = 16;
const TILE_PADDING = 6;
// The gap between tiles, as `.wye-tile-row` spaces them.
const TILE_SPACING = 2;
const MORE_ICON = 16;
// PICK-09: the URL line may be as wide as the tiles or this, whichever is
// larger; the host gives way last, keeping at least this much.
const URL_MIN_WIDTH = 400;
const HOST_MIN_WIDTH = 216;
// The full link's tooltip: its gap under the URL line and its distance from
// the work area's edges.
const TOOLTIP_GAP = 6;

const VERTICAL = Clutter.Orientation.VERTICAL;

function label(text, styleClass, params = {}) {
    return new St.Label({text, style_class: styleClass, ...params});
}

function ellipsize(widget, mode) {
    widget.clutter_text.ellipsize = mode;
    widget.clutter_text.line_wrap = false;
    return widget;
}

/**
 * Moves a label so its glyphs' ink, not its line box, sits in the middle of
 * its parent: a capital's line box has more room below the baseline than
 * above the cap height, which would put an initial off centre.
 *
 * @param {St.Label} widget
 */
function centreInk(widget) {
    widget.connect('notify::allocation', () => {
        const parent = widget.get_parent();
        if (!parent)
            return;
        const [ink] = widget.clutter_text.get_layout().get_extents();
        // The layout is in device pixels.
        const unit = Pango.SCALE * widget.clutter_text.get_resource_scale();
        const box = widget.get_allocation_box();
        const [width, height] = parent.get_allocation_box().get_size();
        const inkX = box.x1 + (ink.x + ink.width / 2) / unit;
        const inkY = box.y1 + (ink.y + ink.height / 2) / unit;
        widget.translation_x = width / 2 - inkX;
        widget.translation_y = height / 2 - inkY;
    });
    return widget;
}

/**
 * The font size of a styled label, CSS px, from its font's name (such as
 * "Adwaita Sans 9.9" in points or "Cantarell 13px" in stage pixels). Read
 * from the string: the Shell crashes when the collector frees a
 * `PangoFontDescription` taken from a theme node or a `ClutterText`.
 *
 * @param {St.Label} widget
 * @param {number} fallback the size when the name gives none, CSS px
 * @returns {number}
 */
function fontPixels(widget, fallback) {
    const match = /([\d.]+)(px)?$/.exec(widget.clutter_text.font_name ?? '');
    if (!match)
        return fallback;
    const size = Number.parseFloat(match[1]);
    return match[2] ? size / themeScale() : size * 96 / 72;
}

/**
 * A profile badge (PICK-06): the profile's picture, or its initial on its
 * colour, in a circle whose ring in the panel's colour cuts it out of the
 * icon under it. The initial is centred on its ink.
 *
 * @param {{image?: string, initial?: string, color?: string|null}} badge
 * @param {number} size
 * @param {boolean} light whether the fill needs dark ink
 * @returns {St.Bin} the profile badge
 */
function badgeActor(badge, size, light) {
    const ring = Math.max(1, Math.round(size / 16));
    const common = `width: ${size}px; height: ${size}px; border-radius: ${size}px; border-width: ${ring}px;`;
    if (badge.image) {
        const path = badge.image.replaceAll('"', '\\"');
        return new St.Bin({
            style_class: 'wye-badge wye-badge-image',
            style: `${common} background-image: url("${path}"); background-size: cover;`,
        });
    }
    const fill = badge.color ? `background-color: ${badge.color};` : '';
    const initialClass = badge.color && light ? 'wye-badge-dark' : 'wye-badge-light';
    const bin = new St.Bin({
        style_class: `wye-badge ${initialClass}`,
        style: `${common} ${fill}`,
    });
    const initial = new St.Widget({layout_manager: new Clutter.BinLayout(), x_expand: true, y_expand: true});
    initial.add_child(centreInk(label(badge.initial, 'wye-badge-initial', {
        style: `font-size: ${Math.round(size * 0.5)}px;`,
        x_align: Clutter.ActorAlign.START,
        y_align: Clutter.ActorAlign.START,
    })));
    bin.set_child(initial);
    return bin;
}

const Tile = GObject.registerClass(
class WyeTile extends St.Button {
    /**
     * Creates a tile with a badge over the icon's lower-start corner (PICK-06).
     *
     * @param {object} entry the rendered tile
     * @param {object} picker the picker metrics and display settings
     * @param {boolean} hasHotkeys whether the row has any hotkeys
     * @param {number} badgeRoom space below every icon to keep labels aligned
     */
    constructor(entry, picker, hasHotkeys, badgeRoom) {
        super({
            style_class: 'wye-tile',
            can_focus: false,
            track_hover: true,
            button_mask: St.ButtonMask.ONE | St.ButtonMask.TWO | St.ButtonMask.THREE,
            accessible_name: entry.name,
        });
        const {metrics, showNames, showBadge} = picker;
        const scale = themeScale();
        const box = new St.BoxLayout({orientation: VERTICAL, style_class: 'wye-tile-box',
            x_expand: true});
        this.set_child(box);
        this._hotkeyLabel = label(entry.hotkeyLabel || ' ', 'wye-hotkey', {
            x_align: Clutter.ActorAlign.CENTER, visible: hasHotkeys,
        });
        box.add_child(this._hotkeyLabel);
        const frame = new St.Widget({
            layout_manager: new Clutter.FixedLayout(),
            width: metrics.icon * scale, height: metrics.icon * scale,
            x_align: Clutter.ActorAlign.CENTER,
            style: `margin-bottom: ${badgeRoom}px;`,
        });
        frame.add_child(new St.Icon({gicon: gicon(entry.icon), icon_size: metrics.icon}));
        if (showBadge && entry.badge) {
            const badge = badgeActor(entry.badge, metrics.badge, entry.badgeLight);
            badge.set_position(-Math.round(metrics.badge / 4) * scale,
                (metrics.icon - Math.round(metrics.badge * 3 / 4)) * scale);
            frame.add_child(badge);
        }
        box.add_child(frame);
        this._name = entry.name;
        this._nameLabel = ellipsize(label(entry.name, 'wye-tile-name', {
            x_align: Clutter.ActorAlign.CENTER, visible: showNames,
        }), Pango.EllipsizeMode.END);
        box.add_child(this._nameLabel);
    }

    /**
     * The name's natural width, for the common tile width (PICK-05).
     *
     * @returns {number} CSS px
     */
    naturalNameWidth() {
        return this._nameLabel.get_preferred_width(-1)[1] / themeScale();
    }

    /** The name's font size, CSS px, while the tile is in the stage. */
    namePixels() {
        return fontPixels(this._nameLabel, KDE_NAME_PX);
    }

    /**
     * Sets the tile's width and cuts the name at the end to it, "…" right
     * after the last letter that fits (PICK-05; Pango would keep a space
     * before it).
     *
     * @remarks The label keeps its natural width, so the tile centres it, but
     * never wider than the tile, so Pango still cuts should the font change
     * under it. The name is measured in the label itself, with its own font;
     * that layout is in device pixels.
     *
     * @param {number} width CSS px
     */
    setWidth(width) {
        this.width = width * themeScale();
        const room = width - 2 * TILE_PADDING;
        this._nameLabel.style = `max-width: ${room}px;`;
        const text = this._nameLabel.clutter_text;
        text.ellipsize = Pango.EllipsizeMode.NONE;
        const scale = text.get_resource_scale() * themeScale();
        const measure = candidate => {
            text.text = candidate;
            return text.get_layout().get_pixel_size()[0] / scale <= room;
        };
        this._nameLabel.text = fitEnd(this._name, measure);
        text.ellipsize = Pango.EllipsizeMode.END;
    }

    setSelected(selected) {
        if (selected)
            this.add_style_pseudo_class('selected');
        else
            this.remove_style_pseudo_class('selected');
    }

    setDimmed(dimmed) {
        this.opacity = dimmed ? 89 : 255;
    }
});

/**
 * The panel and everything in it, for one request at a time.
 */
export class PickerView {
    /**
     * Builds the empty frame. `actor` is the panel; `tooltip` shows the full
     * link and belongs in the same stage-sized parent.
     *
     * @param {object} handlers `hover(index, event)`, `click(index, button)`,
     *   `more()`
     */
    constructor(handlers) {
        this._handlers = handlers;
        // The frame: shadow, then the blurred backdrop, then the tinted
        // panel, all the panel's size.
        this.actor = new St.Widget({
            layout_manager: new Clutter.BinLayout(),
            reactive: true,
            style_class: 'wye-picker',
            accessible_role: 'dialog',
            accessible_name: 'Choose a browser',
        });
        this._shadow = new St.Widget({style_class: 'wye-picker-shadow',
            x_expand: true, y_expand: true});
        this.actor.add_child(this._shadow);
        this._backdrop = null;
        this.panel = new St.BoxLayout({orientation: VERTICAL, style_class: 'wye-picker-panel',
            x_expand: true, y_expand: true});
        this.actor.add_child(this.panel);
        this.tooltip = label('', 'dash-label wye-url-tooltip', {visible: false});
        this.tooltip.clutter_text.line_wrap = true;
        this.tooltip.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        this._area = null;
        this.tiles = [];
    }

    /** PICK-01: blur behind the panel when the Shell can; else opaque. */
    setBlur(enabled) {
        if (enabled && !this._backdrop) {
            try {
                this._backdrop = new Backdrop(PANEL_RADIUS * themeScale());
                this.actor.insert_child_above(this._backdrop, this._shadow);
            } catch (error) {
                console.warn(`Wye picker: no blur (${error.message})`);
                this._backdrop = null;
            }
        } else if (!enabled && this._backdrop) {
            this._backdrop.destroy();
            this._backdrop = null;
        }
        if (this._backdrop)
            this.actor.add_style_class_name('wye-blurred');
        else
            this.actor.remove_style_class_name('wye-blurred');
    }

    setStagePosition(x, y) {
        this.actor.set_position(x, y);
        this._backdrop?.setStagePosition(x, y);
    }

    /**
     * Builds the panel for `picker` (model.parsePicker).
     *
     * @param {object} picker
     * @param {number} room the widest a row of tiles may be, stage pixels
     * @param {{x: number, y: number, width: number, height: number}} area the
     *   work area the picker is on, stage pixels
     */
    build(picker, room, area) {
        this._area = area;
        this.tooltip.hide();
        this.panel.destroy_all_children();
        this.tiles = [];
        const hasHotkeys = picker.tiles.some(entry => entry.hotkey);
        const top = new St.BoxLayout({style_class: 'wye-picker-top', x_align: Clutter.ActorAlign.CENTER});
        this.panel.add_child(top);
        if (picker.tiles.length > 0)
            top.add_child(this._grid(picker, hasHotkeys, room));
        else
            top.add_child(this._empty());
        top.add_child(this._moreColumn(picker, hasHotkeys));
        this.hint = label('', 'wye-hint', {x_align: Clutter.ActorAlign.CENTER, visible: false});
        this.panel.add_child(this.hint);
        if (picker.showUrl)
            this._urlLine(picker.url, top);
        if (picker.preview) {
            this.panel.add_child(label('Preview: choosing a browser opens nothing', 'wye-preview',
                {x_align: Clutter.ActorAlign.CENTER}));
        }
    }

    /**
     * The tiles in rows, all as wide as the longest name needs (PICK-05,
     * PICK-13).
     *
     * @remarks The names are measured and cut while the tiles are in the
     * stage, where they have their style.
     *
     * @param {object} picker
     * @param {boolean} hasHotkeys whether any tile has a hotkey
     * @param {number} room the widest a row may be, stage pixels
     * @returns {St.BoxLayout}
     */
    _grid(picker, hasHotkeys, room) {
        const badgeRoom = picker.showBadge && picker.tiles.some(entry => entry.badge)
            ? Math.ceil(picker.metrics.badge / 4) : 0;
        const tiles = picker.tiles.map((entry, index) => {
            const tile = new Tile(entry, picker, hasHotkeys, badgeRoom);
            tile.connect('motion-event', (_actor, event) => {
                this._handlers.hover(index, event);
                return Clutter.EVENT_PROPAGATE;
            });
            tile.connect('clicked', (_actor, button) => this._handlers.click(index, button));
            return tile;
        });
        this.tiles = tiles;
        const grid = new St.BoxLayout({orientation: VERTICAL, style_class: 'wye-tile-grid'});
        const measure = new St.BoxLayout();
        this.panel.add_child(measure);
        tiles.forEach(tile => measure.add_child(tile));
        const widest = Math.max(0, ...tiles.map(tile => tile.naturalNameWidth()));
        const namePx = tiles.length > 0 ? tiles[0].namePixels() : KDE_NAME_PX;
        const width = tileWidth(widest, picker.metrics, TILE_PADDING, picker.showNames, namePx);
        tiles.forEach(tile => tile.setWidth(width));
        tiles.forEach(tile => measure.remove_child(tile));
        measure.destroy();
        const perRow = columns(tiles.length, width, TILE_SPACING, room / themeScale());
        for (const row of rows(tiles, perRow)) {
            const line = new St.BoxLayout({style_class: 'wye-tile-row'});
            row.forEach(tile => line.add_child(tile));
            grid.add_child(line);
        }
        return grid;
    }

    _empty() {
        const box = new St.BoxLayout({orientation: VERTICAL, style_class: 'wye-empty',
            y_align: Clutter.ActorAlign.CENTER});
        box.add_child(label('No browsers to show', 'wye-empty-title'));
        box.add_child(label('Use ⋯ to open the link another way', 'wye-empty-body'));
        return box;
    }

    /**
     * The "⋯" button, centred on the icons (PICK-08): the column repeats a
     * tile's hotkey row and icon box.
     *
     * @param {object} picker
     * @param {boolean} hasHotkeys whether any tile has a hotkey
     * @returns {St.BoxLayout}
     */
    _moreColumn(picker, hasHotkeys) {
        const column = new St.BoxLayout({orientation: VERTICAL, style_class: 'wye-more-column',
            y_align: picker.tiles.length > 0 ? Clutter.ActorAlign.START : Clutter.ActorAlign.CENTER});
        if (picker.tiles.length > 0) {
            column.add_child(label(' ', 'wye-hotkey', {opacity: 0, visible: hasHotkeys}));
        }
        const box = new St.Widget({
            layout_manager: new Clutter.BinLayout(),
            height: picker.tiles.length > 0 ? picker.metrics.icon * themeScale() : -1,
        });
        this.moreButton = new St.Button({
            style_class: 'wye-more-button',
            can_focus: false,
            accessible_name: 'More targets',
            child: new St.Icon({icon_name: 'view-more-horizontal-symbolic', icon_size: MORE_ICON}),
            x_align: Clutter.ActorAlign.CENTER,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this.moreButton.connect('clicked', () => this._handlers.more());
        box.add_child(this.moreButton);
        column.add_child(box);
        return column;
    }

    /**
     * PICK-09: "from Slack", the host in bold, the rest dimmed and cut in
     * the middle; centred, capped at the tiles' width or URL_MIN_WIDTH, with
     * the full link in a tooltip.
     *
     * @param {{host: string, rest: string, full: string, sourceName: string, sourceIcon: string}} url
     * @param {St.Widget} top the row of tiles
     */
    _urlLine(url, top) {
        const line = new St.BoxLayout({style_class: 'wye-url-line', x_align: Clutter.ActorAlign.CENTER,
            reactive: true, track_hover: true,
            accessible_name: url.sourceName ? `From ${url.sourceName}: ${url.full}` : url.full});
        if (url.sourceName && url.sourceIcon) {
            line.add_child(new St.Icon({gicon: gicon(url.sourceIcon, ['application-x-executable']),
                icon_size: 16, style_class: 'wye-url-icon', y_align: Clutter.ActorAlign.CENTER}));
        }
        if (url.sourceName)
            line.add_child(label(`from ${url.sourceName}`, 'wye-url-source', {y_align: Clutter.ActorAlign.CENTER}));
        const host = ellipsize(label(url.host, 'wye-url-host', {y_align: Clutter.ActorAlign.CENTER}),
            Pango.EllipsizeMode.END);
        line.add_child(host);
        const rest = ellipsize(label(url.rest, 'wye-url-rest', {y_align: Clutter.ActorAlign.CENTER,
            x_expand: true, visible: url.rest !== ''}), Pango.EllipsizeMode.MIDDLE);
        line.add_child(rest);
        line.connect('notify::hover', () => this._showTooltip(line, url.full));
        this.panel.add_child(line);
        const [, natural] = line.get_preferred_width(-1);
        const scale = themeScale();
        const cap = Math.max(top.get_preferred_width(-1)[1], URL_MIN_WIDTH * scale);
        if (natural > cap) {
            line.width = cap;
            const hostWidth = host.get_preferred_width(-1)[1] / scale;
            host.style = `min-width: ${Math.min(hostWidth, HOST_MIN_WIDTH)}px;`;
        }
    }

    /**
     * Shows the full link under the URL line while the pointer is on it
     * (PICK-09), kept inside the work area.
     *
     * @param {St.Widget} line the URL line
     * @param {string} full
     */
    _showTooltip(line, full) {
        if (!line.hover) {
            this.tooltip.hide();
            return;
        }
        this.tooltip.text = full;
        this.tooltip.show();
        const [x, y] = line.get_transformed_position();
        const [lineWidth, lineHeight] = line.get_transformed_size();
        const [, width] = this.tooltip.get_preferred_width(-1);
        const [, height] = this.tooltip.get_preferred_height(width);
        const gap = TOOLTIP_GAP * themeScale();
        const at = place({x: x + lineWidth / 2, y: y + lineHeight + gap + height / 2},
            {width, height}, this._area, gap);
        this.tooltip.set_position(at.x, at.y);
    }

    setSelected(index) {
        this.tiles.forEach((tile, i) => {
            tile.setSelected(i === index);
        });
    }

    setDimmed(dimmed) {
        this.tiles.forEach((tile, i) => {
            tile.setDimmed(dimmed[i]);
        });
    }

    /** PICK-14: what the held modifiers do. */
    setHint(text) {
        this.hint.text = text;
        this.hint.visible = text !== '';
    }

    destroy() {
        this.actor.destroy();
    }
}
