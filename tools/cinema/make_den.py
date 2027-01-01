"""Builds FramePlayerX's den in Blender: a modern flat high over
Midtown Manhattan at night.

    blender -b --factory-startup --python tools/cinema/make_den.py -- \\
        --models target/cinema-models --out DIR --export

Most furniture, the money trees and the print's dawn are Poly Haven's (CC0),
the photographs on the right wall Alfred Stieglitz's (Art Institute of
Chicago, CC0), the floor, walls, rug and marble ambientCG's (CC0), the sofa
Pixion's "Couch Sofa", the coat 3DECraft's "Wool Coat" and the hat and scarf
Farkhad's (all CC-BY 4.0) and the city Carol M. Highsmith's photograph
(Library of Congress, public domain); the room, the joinery, the lamps, the
coat rail and the screen are made here. --models is the folder holding them:
polyhaven/<asset>/*.gltf, ambientcg/<material>/, couch/, coat/ and
hat-scarf/ (each a scene.gltf) and art/ (see docs/DEVELOPMENT.md). --export bakes the lighting and writes the
player's room files into DIR; --preview renders views from the sofa instead.

Blender axes: x right, y towards the screen, z up; metres.
"""
import argparse
import glob
import json
import math
import re
import struct
import sys
from pathlib import Path

import bmesh
import bpy
import numpy as np
from mathutils import Matrix, Vector
from mathutils.bvhtree import BVHTree

sys.path.insert(0, str(Path(__file__).resolve().parent))
import make_cinema as mc  # noqa: E402

# The room: walls at x = ±HALF_W, the back wall at BACK_Y, the screen's wall
# at FRONT_Y, the ceiling at CEILING.
HALF_W = 3.3
BACK_Y = -3.0
FRONT_Y = 3.0
CEILING = 2.8
# The window wall (left): glass from WINDOW_Y0 to WINDOW_Y1, floor to ceiling.
WINDOW_Y0, WINDOW_Y1 = -1.4, 2.3
# The screen: a 16:9 panel on the front wall in three sizes, Small, Medium
# and Large, each (width, bottom edge's height), as low as the unit under it
# lets it be: its middle is a little above the eyes on the sofa. Large is as
# big as fits inside the slats; Medium is the one shown at first.
SCREENS = [(2.4, 0.56), (3.0, 0.50), (3.6, 0.44)]
MEDIUM = 1
SCREEN_W, SCREEN_BOTTOM = SCREENS[MEDIUM]
SCREEN_H = SCREEN_W * 9 / 16
SCREEN_Y = FRONT_Y - 0.07
# The sofa faces the screen; the eyes are over its middle seat.
SOFA_FRONT = -0.35
EYE = Vector((0.0, -0.8, 1.12))

MODELS = None
LIGHTS = []


# ---------------------------------------------------------------- materials


def texture_set(folder):
    """An ambientCG material's colour, roughness and normal maps."""
    root = MODELS / "ambientcg" / folder
    pick = lambda kind: next(iter(glob.glob(str(root / f"*_{kind}.jpg"))), None)  # noqa: E731
    return pick("Color"), pick("Roughness"), pick("NormalGL")


def surface(name, folder, tile, tint=(1, 1, 1), rough=None, bump=0.6, sheen=0.0):
    """A material from an ambientCG set, laid on by box projection in the
    object's own metres, `tile` metres a repeat."""
    m = mc.material(name, (1, 1, 1))
    nodes, links, bsdf = mc.nodes_of(m)
    vector = mc.coords(nodes, 1.0 / tile)
    color, roughness, normal = texture_set(folder)

    def image(path, data):
        node = nodes.new("ShaderNodeTexImage")
        node.image = bpy.data.images.load(path, check_existing=True)
        if data:
            node.image.colorspace_settings.name = "Non-Color"
        node.projection = "BOX"
        node.projection_blend = 0.25
        links.new(vector, node.inputs["Vector"])
        return node.outputs["Color"]

    mix = nodes.new("ShaderNodeMix")
    mix.data_type = "RGBA"
    mix.blend_type = "MULTIPLY"
    mix.inputs["Factor"].default_value = 1.0
    sockets = {s.identifier: s for s in mix.inputs}
    links.new(image(color, False), sockets["A_Color"])
    sockets["B_Color"].default_value = (*tint, 1)
    result = next(s for s in mix.outputs if s.identifier == "Result_Color")
    links.new(result, bsdf.inputs["Base Color"])
    if rough is None and roughness:
        links.new(image(roughness, True), bsdf.inputs["Roughness"])
    else:
        bsdf.inputs["Roughness"].default_value = rough if rough is not None else 0.7
    if normal and bump:
        n = nodes.new("ShaderNodeNormalMap")
        n.inputs["Strength"].default_value = bump
        links.new(image(normal, True), n.inputs["Color"])
        links.new(n.outputs["Normal"], bsdf.inputs["Normal"])
    if sheen:
        bsdf.inputs["Sheen Weight"].default_value = sheen
        bsdf.inputs["Sheen Roughness"].default_value = 0.4
    return m


def build_materials():
    warm = (1.0, 0.74, 0.47)
    return {
        "Floor": surface("Floor", "WoodFloor015", 1.4, (0.8, 0.76, 0.72)),
        "Wall": surface("Wall", "Plaster001", 1.6, (0.86, 0.85, 0.83), bump=0.3),
        "Ceiling": mc.material("Ceiling", (0.82, 0.82, 0.81), 0.9),
        "Feature wall": mc.material("Feature wall", (0.035, 0.035, 0.038), 0.85),
        "Slats": surface("Slats", "Wood095", 1.2, (0.42, 0.27, 0.17), rough=0.55),
        "Felt": mc.material("Felt", (0.012, 0.012, 0.013), 0.95),
        "Rug": surface("Rug", "Carpet016", 0.8, (0.92, 0.9, 0.86), bump=1.0, sheen=0.3),
        "Walnut": surface("Walnut", "Wood095", 0.9, (0.3, 0.2, 0.14), rough=0.45),
        "Marble": surface("Marble", "Marble012", 0.9, (1, 1, 1), rough=0.15, bump=0.2),
        # Not metal: baking keeps no shine, and metal without it is black.
        "Brass": mc.material("Brass", (0.6, 0.43, 0.18), 0.35),
        # Chrome, though baking keeps no shine: a light grey.
        "Wire": mc.material("Wire", (0.6, 0.6, 0.62), 0.35),
        "Shelf LED": mc.material("Shelf LED", (1, 1, 1), 1.0, emission=(1.0, 0.8, 0.6),
                                 strength=6.0),
        "Unit LED": mc.material("Unit LED", (1, 1, 1), 1.0, emission=(1.0, 0.8, 0.6), strength=6.0),
        "Black metal": mc.material("Black metal", (0.02, 0.02, 0.02), 0.35, 0.8),
        "Frame": mc.material("Frame", (0.025, 0.025, 0.027), 0.4, 0.6),
        "Screen": mc.material("Screen", (0.004, 0.004, 0.005), 0.15),
        "Linen shade": mc.material("Linen shade", (0.78, 0.7, 0.58), 0.9,
                                   emission=warm, strength=0.35),
        "Lamp base": mc.material("Lamp base", (0.7, 0.68, 0.64), 0.35),
        "Planter": mc.material("Planter", (0.08, 0.08, 0.08), 0.8),
        "Curtain": mc.material("Curtain", (0.78, 0.76, 0.72), 0.95),
        "Door": mc.material("Door", (0.62, 0.61, 0.59), 0.6),
        "LED": mc.material("LED", (1, 1, 1), 1.0, emission=(1.0, 0.8, 0.6), strength=4.0),
        "Pages": mc.material("Pages", (0.78, 0.75, 0.68), 0.9),
        "Print mat": mc.material("Print mat", (0.82, 0.81, 0.78), 0.9),
        "Print photo": photo_material(),
        "Downlight lens": mc.material("Downlight lens", (1, 1, 1), 1.0, emission=(1.0, 0.8, 0.6),
                                      strength=6.0),
        "Steel": mc.material("Steel", (0.16, 0.16, 0.17), 0.45),
        "Speaker cloth": mc.material("Speaker cloth", (0.045, 0.045, 0.05), 0.95),
        "Opal": mc.material("Opal", (0.8, 0.74, 0.62), 0.6, emission=warm, strength=0.9),
        "Vinyl": mc.material("Vinyl", (0.012, 0.012, 0.013), 0.3),
        "Label": mc.material("Label", (0.55, 0.2, 0.1), 0.7),
        "Console white": mc.material("Console white", (0.7, 0.7, 0.71), 0.4),
    }


def dawn_print():
    """A 3:2 photograph cut from Poly Haven's kiara_1_dawn panorama: 70
    degrees across round the dawn's glow, from 26 degrees above level."""
    pano = bpy.data.images.load(str(MODELS / "art" / "kiara_1_dawn.jpg"))
    w, h = pano.size
    pixels = np.empty(w * h * 4, np.float32)
    pano.pixels.foreach_get(pixels)
    pixels = pixels.reshape(h, w, 4)
    across = int(w * 70 / 360)
    tall = across * 2 // 3
    left = int(w * 222 / 360) - across // 2
    # Image rows run from the bottom.
    top = h - int(h * (0.5 - 26 / 180))
    crop = pixels[top - tall:top, left:left + across]
    image = bpy.data.images.new("Dawn print", across, tall)
    image.pixels.foreach_set(np.ascontiguousarray(crop).ravel())
    image.update()
    bpy.data.images.remove(pano)
    return image


def photograph(name, aspect, trim):
    """A photograph from art/, its paper border (`trim`, a share of each
    side) cut off and its middle cut to `aspect`, width over height."""
    image = bpy.data.images.load(str(MODELS / "art" / name))
    w, h = image.size
    pixels = np.empty(w * h * 4, np.float32)
    image.pixels.foreach_get(pixels)
    pixels = pixels.reshape(h, w, 4)
    x0, y0 = int(w * trim), int(h * trim)
    pixels = pixels[y0:h - y0, x0:w - x0]
    h, w = pixels.shape[:2]
    if w / h > aspect:
        keep = int(h * aspect)
        pixels = pixels[:, (w - keep) // 2:(w - keep) // 2 + keep]
    else:
        keep = int(w / aspect)
        pixels = pixels[(h - keep) // 2:(h - keep) // 2 + keep]
    crop = bpy.data.images.new(name, pixels.shape[1], pixels.shape[0])
    crop.pixels.foreach_set(np.ascontiguousarray(pixels).ravel())
    crop.update()
    bpy.data.images.remove(image)
    return crop


def photo_material(name="Print photo", image=None):
    m = mc.material(name, (1, 1, 1), 0.6)
    nodes, links, bsdf = mc.nodes_of(m)
    tex = nodes.new("ShaderNodeTexImage")
    tex.image = image or dawn_print()
    links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
    keep_own_coordinates(m)
    return m


# -------------------------------------------------------------------- shell


def plane(name, corners, mat, collection):
    bm = bmesh.new()
    bm.faces.new([bm.verts.new(c) for c in corners])
    return mc.to_object(name, bm, [mat], collection)


def wall_with_holes(name, axis, at, span, holes, mat, collection, facing):
    """A wall across `span` (u0, u1) along the other floor axis, floor to
    ceiling, with rectangular `holes` (u0, u1, z0, z1) cut out. `axis` is the
    wall's own axis (0 for x, 1 for y) and `at` its position there; `facing`
    is +1 or -1, which way it faces."""
    u0, u1 = span
    cuts_u = sorted({u0, u1, *[h[0] for h in holes], *[h[1] for h in holes]})
    cuts_z = sorted({0.0, CEILING, *[h[2] for h in holes], *[h[3] for h in holes]})
    bm = bmesh.new()

    def point(u, z):
        return (at, u, z) if axis == 0 else (u, at, z)

    for a, b in zip(cuts_u, cuts_u[1:]):
        for c, d in zip(cuts_z, cuts_z[1:]):
            mid_u, mid_z = (a + b) / 2, (c + d) / 2
            if any(h[0] <= mid_u <= h[1] and h[2] <= mid_z <= h[3] for h in holes):
                continue
            quad = [point(a, c), point(b, c), point(b, d), point(a, d)]
            verts = [bm.verts.new(p) for p in quad]
            face = bm.faces.new(verts)
            face.normal_update()
            want = Vector((facing, 0, 0)) if axis == 0 else Vector((0, facing, 0))
            if face.normal.dot(want) < 0:
                face.normal_flip()
    bmesh.ops.remove_doubles(bm, verts=bm.verts[:], dist=1e-5)
    return mc.to_object(name, bm, [mat], collection)


def build_shell(mats, c):
    floor = plane("Floor", [(-HALF_W, BACK_Y, 0), (HALF_W, BACK_Y, 0), (HALF_W, FRONT_Y, 0),
                            (-HALF_W, FRONT_Y, 0)], mats["Floor"], c)
    # Fine enough for the light that goes out with the room's: the ceiling
    # lights' and, before the TV unit, that unit's own.
    cut(floor, 0, *np.arange(-2.4, 2.5, 0.3))
    cut(floor, 1, *np.arange(BACK_Y + 0.3, 1.2, 0.3),
        *(FRONT_Y - back for back in (1.7, 1.2, 0.9, 0.7, 0.6, 0.5)))
    plane("Ceiling", [(-HALF_W, BACK_Y, CEILING), (-HALF_W, FRONT_Y, CEILING),
                      (HALF_W, FRONT_Y, CEILING), (HALF_W, BACK_Y, CEILING)], mats["Ceiling"], c)
    # The window wall, open from WINDOW_Y0 to WINDOW_Y1.
    wall_with_holes("Window wall", 0, -HALF_W, (BACK_Y, FRONT_Y),
                    [(WINDOW_Y0, WINDOW_Y1, 0.0, CEILING)], mats["Wall"], c, +1)
    wall_with_holes("Right wall", 0, HALF_W, (BACK_Y, FRONT_Y), [], mats["Wall"], c, -1)
    # The back wall, with a closed door, hinged by the corner so it opens
    # over the coats.
    door = (1.7, 2.6, 0.0, 2.2)
    wall_with_holes("Back wall", 1, BACK_Y, (-HALF_W, HALF_W), [door], mats["Wall"], c, +1)
    mc.box("Door", (door[0], BACK_Y - 0.06, 0.0), (door[1], BACK_Y - 0.02, door[3]), mats["Door"],
           bevel=0.003, segments=1, collection=c)
    mc.box("Door reveal", (door[0], BACK_Y - 0.12, -0.01), (door[1], BACK_Y - 0.06, door[3]),
           mats["Door"], collection=c)
    for y0, y1 in ((BACK_Y - 0.02, BACK_Y + 0.045),):
        mc.box("Door handle", (door[0] + 0.05, y0, 1.0), (door[0] + 0.17, y1, 1.02),
               mats["Black metal"], bevel=0.004, segments=1, collection=c)
        mc.box("Door rose", (door[0] + 0.05, y0, 0.98), (door[0] + 0.09, BACK_Y - 0.01, 1.04),
               mats["Black metal"], collection=c)
    for x in (door[0], door[1]):
        mc.box("Door frame", (x - 0.02, BACK_Y - 0.12, 0), (x + 0.02, BACK_Y + 0.01, 2.22),
               mats["Ceiling"], collection=c)
    mc.box("Door head", (door[0] - 0.02, BACK_Y - 0.12, 2.2), (door[1] + 0.02, BACK_Y + 0.01, 2.24),
           mats["Ceiling"], collection=c)
    # The screen's wall: dark, with walnut slats on black felt behind the screen.
    wall_with_holes("Front wall", 1, FRONT_Y, (-HALF_W, HALF_W), [], mats["Feature wall"], c, -1)
    slat_w, gap, half = 0.032, 0.018, 2.3
    plane("Felt", [(-half, FRONT_Y - 0.012, 0.0), (half, FRONT_Y - 0.012, 0.0),
                   (half, FRONT_Y - 0.012, CEILING), (-half, FRONT_Y - 0.012, CEILING)], mats["Felt"], c)
    # Only the slats' fronts and sides can be seen.
    bm = bmesh.new()
    x = -half
    y0, y1 = FRONT_Y - 0.035, FRONT_Y - 0.012
    while x + slat_w <= half + 1e-6:
        corners = [(x, y1), (x, y0), (x + slat_w, y0), (x + slat_w, y1)]
        for (ax, ay), (bx, by) in zip(corners, corners[1:]):
            bm.faces.new([bm.verts.new((ax, ay, 0.0)), bm.verts.new((bx, by, 0.0)),
                          bm.verts.new((bx, by, CEILING)), bm.verts.new((ax, ay, CEILING))])
        x += slat_w + gap
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces[:])
    slats = mc.to_object("Slats", bm, [mats["Slats"]], c)
    for p in slats.data.polygons:
        if p.normal.y > 0.5:
            p.flip()
    # Behind the lamp on the TV unit.
    cut(slats, 2, *(UNIT_TOP + up for up in (0.0, 0.06, 0.12, 0.18, 0.24, 0.3, 0.38, 0.48, 0.6, 0.76, 0.96)),
        beyond=1.2)
    # Skirting along the plain walls.
    for name, lo, hi in (
            ("Skirting right", (HALF_W - 0.012, BACK_Y, 0), (HALF_W, FRONT_Y, 0.08)),
            ("Skirting back", (-HALF_W, BACK_Y, 0), (HALF_W, BACK_Y + 0.012, 0.08))):
        mc.box(name, lo, hi, mats["Ceiling"], collection=c)
    build_window(mats, c)
    build_cove(mats, c)


def build_window(mats, c):
    """Floor-to-ceiling glazing in black frames with a bar low across it,
    and gathered curtains at its ends."""
    x = -HALF_W
    frame = 0.05
    panes = 3
    for k in range(panes + 1):
        y = WINDOW_Y0 + k * (WINDOW_Y1 - WINDOW_Y0) / panes
        mc.box("Mullion", (x - 0.06, y - frame / 2, 0), (x + 0.02, y + frame / 2, CEILING),
               mats["Frame"], collection=c)
    for z0, z1 in ((0, 0.06), (CEILING - 0.06, CEILING)):
        mc.box("Transom", (x - 0.06, WINDOW_Y0, z0), (x + 0.02, WINDOW_Y1, z1), mats["Frame"],
               collection=c)
    # A bar across the glass, low down.
    mc.box("Transom", (x - 0.06, WINDOW_Y0, 0.9), (x + 0.02, WINDOW_Y1, 0.95), mats["Frame"],
           collection=c)
    # Gathered curtains at both ends of the glass, on a track.
    for y0, y1 in ((WINDOW_Y0 - 0.15, WINDOW_Y0 + 0.45), (WINDOW_Y1 - 0.45, WINDOW_Y1 + 0.15)):
        curtain(mats, x + 0.12, y0, y1, c)
    mc.box("Curtain track", (x + 0.08, WINDOW_Y0 - 0.2, CEILING - 0.04),
           (x + 0.16, WINDOW_Y1 + 0.2, CEILING), mats["Frame"], collection=c)
    # The city: a band round the eyes, far out.
    city(c)


def curtain(mats, x, y0, y1, c, folds=7, depth=0.07):
    bm = bmesh.new()
    steps = folds * 8
    rows = []
    for z in (0.01, CEILING - 0.05):
        row = []
        for i in range(steps + 1):
            t = i / steps
            y = y0 + t * (y1 - y0)
            row.append(bm.verts.new((x + depth * math.sin(t * folds * 2 * math.pi), y, z)))
        rows.append(row)
    for i in range(steps):
        bm.faces.new([rows[0][i], rows[0][i + 1], rows[1][i + 1], rows[1][i]])
    obj = mc.to_object("Curtain", bm, [mats["Curtain"]], c, smooth=True)
    s = obj.modifiers.new("Thickness", "SOLIDIFY")
    s.thickness = 0.006
    mc.apply_modifiers(obj)
    return obj


# The view: Carol M. Highsmith's photograph of Midtown Manhattan at night
# from the World Trade Center (Library of Congress, public domain), laid on a
# band round the eyes as wide as VIEW_WIDTH degrees, its middle VIEW_DOWN
# degrees below level: looking out and a little down from a high floor.
VIEW_WIDTH = 72.0
VIEW_DOWN = 10.0


# How much the photograph's darker tones sink, against its lights.
# The bake's filmic curve lifts dark tones, so the sky needs a steep one.
CITY_GAMMA = 4.0


def city(c, radius=70.0, strength=2.0):
    """The city through the window: the photograph on a band of a cylinder
    round the eyes, lit by its own light. Above the photograph its haze
    goes on."""
    m = bpy.data.materials.new("City")
    m.use_nodes = True
    nodes, links = m.node_tree.nodes, m.node_tree.links
    for n in list(nodes):
        nodes.remove(n)
    coords = nodes.new("ShaderNodeUVMap")
    coords.uv_map = "Photo"
    image = nodes.new("ShaderNodeTexImage")
    image.image = bpy.data.images.load(str(MODELS / "art" / "Empire_State_Building_at_night.jpg"),
                                       check_existing=True)
    image.extension = "EXTEND"
    links.new(coords.outputs["UV"], image.inputs["Vector"])
    # Above the photograph, its haze: the average of its top rows, faded in
    # over its last few rows.
    width_px, height_px = image.image.size
    pixels = np.empty(width_px * height_px * 4, np.float32)
    image.image.pixels.foreach_get(pixels)
    top_rows = pixels.reshape(height_px, width_px, 4)[-max(height_px // 50, 1):, :, :3]
    haze = [((c + 0.055) / 1.055) ** 2.4 for c in top_rows.mean(axis=(0, 1))]
    along = nodes.new("ShaderNodeSeparateXYZ")
    links.new(coords.outputs["UV"], along.inputs["Vector"])
    fade = nodes.new("ShaderNodeMapRange")
    fade.inputs["From Min"].default_value = 0.96
    fade.inputs["From Max"].default_value = 1.02
    links.new(along.outputs["Y"], fade.inputs["Value"])
    mix = nodes.new("ShaderNodeMix")
    mix.data_type = "RGBA"
    sockets = {s.identifier: s for s in mix.inputs}
    links.new(fade.outputs["Result"], sockets["Factor_Float"])
    links.new(image.outputs["Color"], sockets["A_Color"])
    sockets["B_Color"].default_value = (*haze, 1.0)
    # Night: the sky's haze and the buildings' faces sink, the lights in
    # them stay, so the city shows by its own light and not as if lit.
    night = nodes.new("ShaderNodeGamma")
    night.inputs["Gamma"].default_value = CITY_GAMMA
    links.new(next(o for o in mix.outputs if o.identifier == "Result_Color"),
              night.inputs["Color"])
    emit = nodes.new("ShaderNodeEmission")
    emit.inputs["Strength"].default_value = strength
    links.new(night.outputs["Color"], emit.inputs["Color"])
    output = nodes.new("ShaderNodeOutputMaterial")
    links.new(emit.outputs["Emission"], output.inputs["Surface"])
    # Straight out of the window's middle from the eyes.
    middle = math.degrees(math.atan2((WINDOW_Y0 + WINDOW_Y1) / 2 - EYE.y, -HALF_W - EYE.x)) % 360
    width, height = VIEW_WIDTH, VIEW_WIDTH * image.image.size[1] / image.image.size[0]
    bottom = -VIEW_DOWN - height / 2
    bm = bmesh.new()
    uv = bm.loops.layers.uv.new("Photo")
    columns, rows = 48, 16
    grid = []
    for j in range(rows + 1):
        el = -45.0 + 85.0 * j / rows
        row = []
        for i in range(columns + 1):
            az = middle + 65.0 - 130.0 * i / columns
            a, e = math.radians(az), math.radians(el)
            d = Vector((math.cos(a) * math.cos(e), math.sin(a) * math.cos(e), math.sin(e)))
            row.append((bm.verts.new(EYE + d * radius), ((middle + width / 2 - az) / width,
                                                          (el - bottom) / height)))
        grid.append(row)
    for j in range(rows):
        for i in range(columns):
            corners = [grid[j][i], grid[j][i + 1], grid[j + 1][i + 1], grid[j + 1][i]]
            face = bm.faces.new([v for v, _ in corners])
            for loop, (_, coord) in zip(face.loops, corners):
                loop[uv].uv = coord
    obj = mc.to_object("City", bm, [m], c)
    # Its faces face the eyes.
    for p in obj.data.polygons:
        if (p.center - EYE).dot(p.normal) > 0:
            p.flip()
    return obj


def build_cove(mats, c):
    """Warm light hidden on a ledge near the ceiling along the right and back
    walls, washing up the walls and across the ceiling."""
    z = CEILING - 0.28
    ledges = [
        ((HALF_W - 0.16, BACK_Y, z - 0.04), (HALF_W, FRONT_Y - 0.6, z)),
        ((-HALF_W, BACK_Y, z - 0.04), (HALF_W, BACK_Y + 0.16, z)),
    ]
    for lo, hi in ledges:
        mc.box("Cove ledge", lo, hi, mats["Ceiling"], collection=c)
    for (lo, hi), across in zip(ledges, ("x", "y")):
        # A lip at the ledge's front edge hides the strip from the room.
        if across == "x":
            mc.box("Cove lip", (lo[0], lo[1], hi[2]), (lo[0] + 0.015, hi[1], hi[2] + 0.06),
                   mats["Ceiling"], collection=c)
            strip_lo = (lo[0] + 0.05, lo[1] + 0.1, hi[2])
            strip_hi = (lo[0] + 0.07, hi[1] - 0.1, hi[2] + 0.01)
        else:
            mc.box("Cove lip", (lo[0], hi[1] - 0.015, hi[2]), (hi[0] - 0.16, hi[1], hi[2] + 0.06),
                   mats["Ceiling"], collection=c)
            strip_lo = (lo[0] + 0.1, hi[1] - 0.07, hi[2])
            strip_hi = (hi[0] - 0.26, hi[1] - 0.05, hi[2] + 0.01)
        mc.box("LED", strip_lo, strip_hi, mats["LED"], collection=c)
        length = max(strip_hi[0] - strip_lo[0], strip_hi[1] - strip_lo[1])
        centre = (Vector(strip_lo) + Vector(strip_hi)) / 2 + Vector((0, 0, 0.03))
        light = area_light("Cove light", centre, centre + Vector((0, 0, 1)), 3.5 * length,
                           length if across == "x" else 0.04, 0.04 if across == "x" else length,
                           colour=(1.0, 0.76, 0.52))
        light.data.shape = "RECTANGLE"
        if across == "x":
            light.data.size, light.data.size_y = 0.04, length
        else:
            light.data.size, light.data.size_y = length, 0.04


def area_light(name, at, target, power, size, size_y=None, colour=(1.0, 0.8, 0.6)):
    data = bpy.data.lights.new(name, "AREA")
    data.energy = power
    data.color = colour
    if size_y is not None:
        data.shape = "RECTANGLE"
        data.size, data.size_y = size, size_y
    else:
        data.size = size
    obj = mc.link(bpy.data.objects.new(name, data))
    obj.location = at
    obj.rotation_euler = (target - at).to_track_quat("-Z", "Y").to_euler()
    LIGHTS.append(obj)
    return obj


def point_light(name, at, power, radius, colour=(1.0, 0.78, 0.56)):
    data = bpy.data.lights.new(name, "POINT")
    data.energy = power
    data.color = colour
    data.shadow_soft_size = radius
    obj = mc.link(bpy.data.objects.new(name, data))
    obj.location = at
    LIGHTS.append(obj)
    return obj


def spot_light(name, at, power, angle, radius, colour=(1.0, 0.78, 0.56)):
    """A light shining straight down in a cone `angle` degrees wide."""
    data = bpy.data.lights.new(name, "SPOT")
    data.energy = power
    data.color = colour
    data.spot_size, data.spot_blend = math.radians(angle), 0.8
    data.shadow_soft_size = radius
    obj = mc.link(bpy.data.objects.new(name, data))
    obj.location = at
    LIGHTS.append(obj)
    return obj


# ---------------------------------------------------------------- furniture


def import_model(asset, pick=None, most=None):
    """A Poly Haven model as one object at its own origin, its parts joined,
    `pick` choosing parts by how their names end, simplified to about
    `most` triangles."""
    path = glob.glob(str(MODELS / "polyhaven" / asset / "*.gltf"))[0]
    before = set(bpy.data.objects)
    bpy.ops.import_scene.gltf(filepath=path)
    new = [o for o in bpy.data.objects if o not in before]
    # A second import of the same model numbers its parts' names: .001.
    meshes = [o for o in new if o.type == "MESH"
              and (pick is None or o.name.split(".")[0].endswith(tuple(pick)))]
    for o in meshes:
        world = o.matrix_world.copy()
        o.parent = None
        o.matrix_world = world
    for o in new:
        if o not in meshes:
            bpy.data.objects.remove(o, do_unlink=True)
    for o in meshes:
        o.data.transform(o.matrix_world)
        o.matrix_world = Matrix.Identity(4)
        drop_glass(o)
        for m in o.data.materials:
            keep_own_coordinates(m)
    obj = mc.join(meshes, asset) if len(meshes) > 1 else meshes[0]
    obj.data.calc_loop_triangles()
    count = len(obj.data.loop_triangles)
    if most and count > most:
        d = obj.modifiers.new("Fewer faces", "DECIMATE")
        d.ratio = most / count
        mc.apply_modifiers(obj)
    obj["unwrapped"] = True
    return obj


def vase(number):
    """A Poly Haven vase without its inner wall, which would show through the
    outer one from the sofa: the headset can't tell so little apart."""
    obj = import_model(f"ceramic_vase_{number:02}", most=3000)
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    bm.normal_update()
    low, high = (Vector(f(v.co[i] for v in bm.verts) for i in range(3)) for f in (min, max))
    middle = (low + high) / 2

    def inner(face):
        out = face.calc_center_median() - middle
        out.z = 0
        return out.length > 1e-6 and face.normal.dot(out.normalized()) < -0.05

    bmesh.ops.delete(bm, geom=[f for f in bm.faces if inner(f)], context="FACES")
    bm.to_mesh(obj.data)
    bm.free()
    return obj


def drop_glass(obj):
    """Takes out a model's glass: baked, it would be an opaque sheet."""
    glass = {i for i, m in enumerate(obj.data.materials) if m and "glass" in m.name.lower()}
    if not glass:
        return
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    bmesh.ops.delete(bm, geom=[f for f in bm.faces if f.material_index in glass], context="FACES")
    bm.to_mesh(obj.data)
    bm.free()


def keep_own_coordinates(m):
    """Points the model's textures at its own coordinates, so another UV map
    can be made for baking."""
    if not m or not m.use_nodes:
        return
    tree = m.node_tree
    for n in list(tree.nodes):
        if n.type == "TEX_IMAGE" and not n.inputs["Vector"].is_linked:
            uv = tree.nodes.new("ShaderNodeUVMap")
            uv.uv_map = "UVMap"
            tree.links.new(uv.outputs["UV"], n.inputs["Vector"])


def place(obj, centre, yaw=0.0, bottom=0.0, scale=1.0, top=None):
    """Turns `obj` by `yaw` degrees (its front faces -y at 0), scales it, and
    stands it with its middle at `centre` (x, y) and its lowest point at
    `bottom`, or its highest at `top`."""
    obj.data.transform(Matrix.Rotation(math.radians(yaw), 4, "Z") @ Matrix.Scale(scale, 4))
    xs = [v.co for v in obj.data.vertices]
    lo = Vector((min(v.x for v in xs), min(v.y for v in xs), min(v.z for v in xs)))
    hi = Vector((max(v.x for v in xs), max(v.y for v in xs), max(v.z for v in xs)))
    z = (top - hi.z) if top is not None else (bottom - lo.z)
    move = Vector((centre[0] - (lo.x + hi.x) / 2, centre[1] - (lo.y + hi.y) / 2, z))
    obj.data.transform(Matrix.Translation(move))
    obj.data.update()
    return obj


# The sofa: "Couch Sofa" by Pixion (CC-BY 4.0), downloaded from Sketchfab
# into couch/ (see docs/DEVELOPMENT.md): each part kept and the triangles it
# is simplified to, if fewer than it has. The small cushion in the middle,
# where you sit, is left out.
SOFA_PARTS = {
    "Base_sofa Cloth_0": None, "sideFrame_sofa Cloth_0": None,
    "Feet_strip garnish_0": None, "side strip_strip garnish_0": None,
    "seat_sofa Cloth_0": 22000,
    "cushion.003_sofa Cloth_0": 8000, "cushion.004_sofa Cloth_0": 8000,
    "cushion.005_sofa Cloth_0": 8000,
    "cushionSmall_cushoinsmall_0": None, "cushionSmall_piping_0": None,
    "cushionSmall.001_cushoinsmall_0": None, "cushionSmall.001_piping_0": None,
}
# A splash of colour on the end cushions: the left one takes the left-out
# cushion's orange ikat, the right one's print is dyed deep green.
SOFA_MATERIALS = {"cushionSmall.001_cushoinsmall_0": "cushoinsmall.001",
                  "cushionSmall.001_piping_0": "piping.001"}
GREEN_CUSHION = "cushionSmall_cushoinsmall_0"
CUSHION_GREEN = (0.05, 0.2, 0.15)


def gltf_parts(folder, names, most=None):
    """The meshes named `names` of the glTF in `folder` (see
    docs/DEVELOPMENT.md), as they stand in the model, each simplified to
    about `most[name]` triangles if it has more."""
    before = set(bpy.data.objects)
    bpy.ops.import_scene.gltf(filepath=str(MODELS / folder / "scene.gltf"))
    new = [o for o in bpy.data.objects if o not in before]
    # A second import of the same model numbers its parts' names: .001.
    name = {o: re.sub(r"\.\d{3}$", "", o.name) for o in new}
    parts = [o for o in new if o.type == "MESH" and name[o] in names]
    for o in parts:
        world = o.matrix_world.copy()
        o.parent = None
        o.matrix_world = world
    for o in new:
        if o not in parts:
            bpy.data.objects.remove(o, do_unlink=True)
    for o in parts:
        o.data.transform(o.matrix_world)
        o.matrix_world = Matrix.Identity(4)
        o.data.calc_loop_triangles()
        limit = (most or {}).get(name[o])
        if limit and len(o.data.loop_triangles) > limit:
            d = o.modifiers.new("Fewer faces", "DECIMATE")
            d.ratio = limit / len(o.data.loop_triangles)
            mc.apply_modifiers(o)
        for m in o.data.materials:
            keep_own_coordinates(m)
            not_metal(m)
    return parts


def couch():
    """The sofa's parts, turned to face the screen with its front edge at
    SOFA_FRONT, standing on the floor. They stay apart: their texture
    layouts overlap one another."""
    parts = gltf_parts("couch", SOFA_PARTS, SOFA_PARTS)
    green = None
    for o in parts:
        if o.name in SOFA_MATERIALS:
            o.data.materials[0] = bpy.data.materials[SOFA_MATERIALS[o.name]]
            keep_own_coordinates(o.data.materials[0])
            not_metal(o.data.materials[0])
        if o.name == GREEN_CUSHION:
            green = o.data.materials[0].copy()
            o.data.materials[0] = green
        # Its front faces -y, its front edge at y = -0.55 and its feet at
        # z = -0.4.
        o.data.transform(Matrix.Translation((0.0, SOFA_FRONT - 0.55, 0.4))
                         @ Matrix.Rotation(math.pi, 4, "Z"))
        # Its linen repeats and a cushion's front and back share their
        # print: each part's pieces are spread apart.
        o["unwrapped"] = True
        o["repack"] = True
        o["sofa"] = True
    if green:
        dye(green, CUSHION_GREEN, keep_light=True)
    return parts


# The coat's colour. Dyed, the maker's red label in the scan's collar goes
# too.
COAT_CHARCOAL = (0.16, 0.16, 0.17)


def peg_axis(peg, x):
    """The height of a coat_rail peg's axis at `x`."""
    return peg.z + (HALF_W - PEG_MIDDLE - x) * math.tan(math.radians(PEG_TILT))


def coat(mats, peg, out, colour, c):
    """3DECraft's "Wool Coat" on its hanger, a wire hook added to the
    hanger and hung over `peg` `out` metres from the wall, the coat facing
    the room and pressed flat against the wall as a hung coat is."""
    (obj,) = gltf_parts("coat", ("Object_2",), {"Object_2": 12000})
    mesh = obj.data
    # The scan keeps the hanger's neck but not its thin hook: the hook came
    # out of the little stub at the front of the neck's top, here. (The
    # collar behind it stands as high.)
    neck = Vector((0.0, -0.003, 1.084))
    x = HALF_W - out
    radius, wire, stem = 0.016, 0.0025, 0.02
    # The hook's curve, round the peg, its inside resting on the peg's top.
    centre = Vector((x, peg.y, peg_axis(peg, x) + PEG_RADIUS + wire - radius))
    points = [centre + Vector((0.0, -radius, -stem - 0.01)), centre + Vector((0.0, -radius, 0.0))]
    for a in range(180, -40, -10):
        points.append(centre + Vector((0.0, radius * math.cos(math.radians(a)),
                                       radius * math.sin(math.radians(a)))))
    # Its front faces -y; half as deep, measured from the neck.
    mesh.transform(Matrix.Translation(centre + Vector((0.0, -radius, -stem)))
                   @ Matrix.Rotation(math.radians(-90), 4, "Z")
                   @ Matrix.Diagonal((1.0, 0.5, 1.0, 1.0))
                   @ Matrix.Translation(-neck))
    dyed = mesh.materials[0].copy()
    mesh.materials[0] = dyed
    dye(dyed, colour)
    # A scan's texture is many small pieces: spread apart for baking.
    obj["unwrapped"] = True
    obj["repack"] = True
    return obj, tube("Hanger hook", points, wire, mats["Wire"], c)


def tube(name, points, radius, mat, c):
    """A round wire along `points`."""
    curve = bpy.data.curves.new(name, "CURVE")
    curve.dimensions = "3D"
    curve.bevel_depth = radius
    curve.bevel_resolution = 3
    curve.use_fill_caps = True
    spline = curve.splines.new("POLY")
    spline.points.add(len(points) - 1)
    for point, co in zip(spline.points, points):
        point.co = (*co, 1.0)
    shape = bpy.data.objects.new(name, curve)
    c.objects.link(shape)
    mesh = bpy.data.meshes.new_from_object(shape.evaluated_get(bpy.context.evaluated_depsgraph_get()))
    bpy.data.objects.remove(shape, do_unlink=True)
    bpy.data.curves.remove(curve)
    mesh.materials.append(mat)
    obj = bpy.data.objects.new(name, mesh)
    c.objects.link(obj)
    return obj


def hat_and_scarf(hat_peg, scarf_peg):
    """Farkhad's hat and scarf, taken off their coat stand and hung on two
    pegs that point into the room."""
    hat, scarf = sorted(gltf_parts("hat-scarf", ("Hat__0", "Scarf__0")), key=lambda o: o.name)
    for o in (hat, scarf):
        thicken(o, SHELL_GAP)
    # The hat hangs from a hook pointing +y, its tip at about (0, 0.25,
    # 1.96).
    hat.data.transform(Matrix.Translation((HALF_W - 0.15, hat_peg.y, hat_peg.z + 0.02))
                       @ Matrix.Rotation(math.radians(90), 4, "Z")
                       @ Matrix.Translation((0.0, -0.25, -1.96)))
    # The scarf is folded over a hook pointing -x: it spans x -0.23 to
    # -0.037, its fold's top at z 1.762 in the middle (x -0.14) and rising
    # 0.05 m in 0.12 m towards the tip. Turned round, narrowed to fit
    # between the rail and the peg's knob, sheared to the peg's slope (its
    # ends still hanging straight) and laid on the peg.
    narrow = 0.6
    shear = Matrix.Identity(4)
    shear[2][0] = 0.05 / 0.12 / narrow + math.tan(math.radians(PEG_TILT))
    # Turned round, its old tip end (x -0.23) is by the rail.
    x = HALF_W - 0.035 - (0.23 - 0.14) * narrow
    scarf.data.transform(Matrix.Translation((x, scarf_peg.y, peg_axis(scarf_peg, x) + PEG_RADIUS
                                             + 0.008 - SHELL_GAP))
                         @ Matrix.Rotation(math.radians(180), 4, "Z")
                         @ shear
                         @ Matrix.Diagonal((narrow, 1.0, 1.0, 1.0))
                         @ Matrix.Translation((0.14, 0.0, -1.762)))
    for o in (hat, scarf):
        o["unwrapped"] = True
        o["repack"] = True
    return hat, scarf


# How far thicken() pushes each side of a thin model apart. The player's
# 16-bit depth, its near plane 5 cm away, tells surfaces apart only some 3.5
# mm apart at the hat's 3.4 m from the sofa: closer, they show through each
# other in stripes.
SHELL_GAP = 0.003


def thicken(obj, by):
    """Joins a model's pieces where they meet and moves every point `by`
    metres outwards, so its thin parts (a brim's top and underside, a
    scarf's two layers) stand apart."""
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=0.0005)
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    bm.normal_update()
    for v in bm.verts:
        v.co += v.normal * by
    bm.to_mesh(obj.data)
    bm.free()


def not_metal(m):
    """Baking keeps no shine, and metal without it is black."""
    if not m or not m.use_nodes:
        return
    for n in m.node_tree.nodes:
        if n.type == "BSDF_PRINCIPLED":
            for link in list(n.inputs["Metallic"].links):
                m.node_tree.links.remove(link)
            n.inputs["Metallic"].default_value = 0.0


def dye(m, colour, keep_light=False):
    """Recolours a material's base colour texture to `colour`, keeping its
    light and dark; with `keep_light`, its light parts stay as they are."""
    tree = m.node_tree
    bsdf = next(n for n in tree.nodes if n.type == "BSDF_PRINCIPLED")
    link = bsdf.inputs["Base Color"].links[0]
    grey = tree.nodes.new("ShaderNodeRGBToBW")
    tree.links.new(link.from_socket, grey.inputs["Color"])
    tint = tree.nodes.new("ShaderNodeMix")
    tint.data_type = "RGBA"
    sockets = {s.identifier: s for s in tint.inputs}
    if keep_light:
        # Dark ink becomes the colour, light ground stays light.
        sockets["Factor_Float"].default_value = 1.0
        tint.blend_type = "MIX"
        ramp = tree.nodes.new("ShaderNodeMapRange")
        ramp.inputs["From Min"].default_value = 0.15
        ramp.inputs["From Max"].default_value = 0.6
        tree.links.new(grey.outputs["Val"], ramp.inputs["Value"])
        tree.links.new(ramp.outputs["Result"], sockets["Factor_Float"])
        sockets["A_Color"].default_value = (*colour, 1.0)
        tree.links.new(link.from_socket, sockets["B_Color"])
    else:
        tint.blend_type = "MULTIPLY"
        sockets["Factor_Float"].default_value = 1.0
        tree.links.new(grey.outputs["Val"], sockets["A_Color"])
        sockets["B_Color"].default_value = (*(c / 0.6 for c in colour), 1.0)
    tree.links.new(next(o for o in tint.outputs if o.identifier == "Result_Color"),
                   bsdf.inputs["Base Color"])


def side_table(mats, x, y, height, c):
    """A round marble-topped side table on a brass stem."""
    parts = [mc.cylinder("Side table top", (x, y, height - 0.015), 0.26, 0.03, mats["Marble"], 64, c),
             mc.cylinder("Side table stem", (x, y, height / 2), 0.022, height - 0.03, mats["Brass"],
                         24, c),
             mc.cylinder("Side table foot", (x, y, 0.01), 0.17, 0.02, mats["Brass"], 64, c)]
    return mc.join(parts, "Side table")


def lamp_shade(name, centre, radius, height, mats, c):
    bm = bmesh.new()
    bmesh.ops.create_cone(bm, cap_ends=False, segments=48, radius1=radius, radius2=radius * 0.92,
                          depth=height)
    bmesh.ops.translate(bm, verts=bm.verts[:], vec=centre)
    obj = mc.to_object(name, bm, [mats["Linen shade"]], c, smooth=True)
    s = obj.modifiers.new("Thickness", "SOLIDIFY")
    s.thickness = 0.004
    mc.apply_modifiers(obj)
    return obj


def floor_lamp(mats, x, y, c):
    parts = [mc.cylinder("Lamp foot", (x, y, 0.01), 0.15, 0.02, mats["Brass"], 48, c),
             mc.cylinder("Lamp pole", (x, y, 0.75), 0.011, 1.48, mats["Brass"], 16, c)]
    shade = lamp_shade("Floor lamp shade", (x, y, 1.56), 0.23, 0.32, mats, c)
    point_light("Floor lamp", Vector((x, y, 1.5)), 45.0, 0.05)
    return mc.join(parts, "Floor lamp"), shade


def table_lamp(mats, x, y, z, c):
    base = mc.cylinder("Table lamp base", (x, y, z + 0.15), 0.06, 0.3, mats["Brass"], 32, c)
    shade = lamp_shade("Table lamp shade", (x, y, z + 0.4), 0.17, 0.22, mats, c)
    point_light("Table lamp", Vector((x, y, z + 0.38)), 22.0, 0.04)
    return base, shade


def surfaces(obj, x, y):
    """The heights of what faces up in `obj` straight down through (x, y),
    lowest first: a shelf unit's shelves."""
    tree = BVHTree.FromObject(obj, bpy.context.evaluated_depsgraph_get())
    found, z = [], CEILING + 1.0
    while True:
        hit, normal, _, _ = tree.ray_cast(Vector((x, y, z)), Vector((0, 0, -1)))
        if hit is None:
            return sorted(found)
        if normal.z > 0.7:
            found.append(hit.z)
        z = hit.z - 0.003


def on(shelf, item, x, y, level, yaw=0.0, scale=1.0):
    """Stands `item` on `shelf`'s `level`-th surface down through (x, y),
    counting from the top (-1) or the bottom (0)."""
    heights = surfaces(shelf, x, y)
    return place(item, (x, y), yaw, bottom=heights[level] + 0.001, scale=scale)


def book_stack(mats, x, y, z, yaw, c):
    """Three hardbacks lying on each other, a little askew."""
    covers = [(0.09, 0.2, 0.16), (0.12, 0.12, 0.13), (0.5, 0.22, 0.12)]
    sizes = [(0.32, 0.24, 0.035), (0.28, 0.21, 0.03), (0.25, 0.19, 0.028)]
    parts, h = [], z
    for k, ((w, d, t), colour) in enumerate(zip(sizes, covers)):
        name = f"Book cover {k}"
        cover = mats.get(name) or mats.setdefault(name, mc.material(name, colour, 0.55))
        turn = Matrix.Rotation(math.radians(yaw + (k - 1) * 7), 4, "Z")
        for name, lo, hi, mat in (
                ("Cover", (-w / 2, -d / 2, 0), (w / 2, d / 2, t), cover),
                ("Pages", (-w / 2 + 0.004, -d / 2 + 0.004, 0.004), (w / 2 + 0.001, d / 2 - 0.004,
                                                                    t - 0.004),
                 mats["Pages"])):
            part = mc.box(name, lo, hi, mat, bevel=0.002, segments=1, collection=c)
            part.data.transform(Matrix.Translation((x, y, h)) @ turn)
            parts.append(part)
        h += t
    return mc.join(parts, "Book stack")


def framed_print(mats, centre, width, height, c, facing=Vector((0, 1, 0))):
    """A photograph behind a white mat in a thin black frame, on a wall,
    facing `facing`. The photograph is from dawn_print."""
    frame_w, mat_w, depth = 0.03, 0.08, 0.03
    turn = facing.to_track_quat("Y", "Z").to_matrix().to_4x4()
    move = Matrix.Translation(centre) @ turn
    w, h = width / 2, height / 2
    parts = [mc.box("Print frame", (-w, 0.0, -h), (w, depth, h), mats["Frame"], bevel=0.003,
                    segments=1, collection=c)]
    parts.append(plane("Print mat", [(-w + frame_w, depth + 0.001, -h + frame_w),
                                     (w - frame_w, depth + 0.001, -h + frame_w),
                                     (w - frame_w, depth + 0.001, h - frame_w),
                                     (-w + frame_w, depth + 0.001, h - frame_w)],
                       mats["Print mat"], c))
    for p in parts:
        p.data.transform(move)
    inner = frame_w + mat_w
    photo = plane("Print photo", [(-w + inner, depth + 0.002, -h + inner),
                                  (w - inner, depth + 0.002, -h + inner),
                                  (w - inner, depth + 0.002, h - inner),
                                  (-w + inner, depth + 0.002, h - inner)], mats["Print photo"], c)
    photo.data.transform(move)
    uv = photo.data.uv_layers.new(name="UVMap")
    for loop, corner in zip(uv.data, ((0, 0), (1, 0), (1, 1), (0, 1))):
        loop.uv = corner
    photo["unwrapped"] = True
    for p in parts:
        if p.data.polygons[0].normal.dot(facing) < 0 and p.name.startswith("Print mat"):
            p.data.polygons[0].flip()
    if photo.data.polygons[0].normal.dot(facing) < 0:
        photo.data.flip_normals()
    return [mc.join(parts, "Print"), photo]


def console(mats, x, y, width, c):
    """A slim marble-topped console on brass legs, against the back wall."""
    depth, height = 0.34, 0.78
    parts = [mc.box("Console top", (x - width / 2, y - depth / 2, height - 0.03),
                    (x + width / 2, y + depth / 2, height), mats["Marble"], bevel=0.004, segments=1,
                    collection=c)]
    for sx in (-1, 1):
        for sy in (-1, 1):
            lx, ly = x + sx * (width / 2 - 0.04), y + sy * (depth / 2 - 0.03)
            parts.append(mc.box("Console leg", (lx - 0.011, ly - 0.011, 0), (lx + 0.011, ly + 0.011,
                                                                          height - 0.03),
                                mats["Brass"], collection=c))
    return mc.join(parts, "Console"), height


def downlights(mats, c):
    """Recessed ceiling lights, on only with the room's: dark rims round
    bright lenses, each throwing a soft pool of light down."""
    parts = []
    for x in (-1.6, 0.0, 1.6):
        for y in (-1.9, 1.4):
            parts.append(mc.cylinder("Downlight rim", (x, y, CEILING - 0.004), 0.055, 0.008,
                                     mats["Black metal"], 24, c))
            parts.append(mc.cylinder("Downlight lens", (x, y, CEILING - 0.009), 0.04, 0.004,
                                     mats["Downlight lens"], 24, c))
            spot_light("Downlight", Vector((x, y, CEILING - 0.02)), 140.0, 80, 0.03)
    return mc.join(parts, "Downlights")


def walnut_unit(mats, x0, x1, c):
    """A built-in walnut wall unit on the back wall from x0 to x1: closed
    cupboards under a marble top, open niches above lit by warm strips under
    each shelf. Returns its parts, its bays (x0, x1) and the heights things
    stand on in them, lowest first."""
    depth, top, counter = 0.42, 2.38, 0.8
    y0, y1 = BACK_Y, BACK_Y + depth
    bays = 4
    board = 0.03
    parts = [
        mc.box("Unit plinth", (x0 + 0.02, y0, 0.0), (x1 - 0.02, y1 - 0.05, 0.08), mats["Felt"],
               collection=c),
        mc.box("Unit carcass", (x0, y0, 0.08), (x1, y1 - 0.025, counter - 0.02), mats["Felt"],
               collection=c),
        mc.box("Unit counter", (x0 - 0.01, y0, counter - 0.02), (x1 + 0.01, y1 + 0.01, counter),
               mats["Marble"], bevel=0.003, segments=1, collection=c),
        mc.box("Unit back", (x0, y0, counter), (x1, y0 + 0.012, top), mats["Walnut"], collection=c),
        mc.box("Unit top", (x0 - 0.01, y0, top - board), (x1 + 0.01, y1 - 0.06, top),
               mats["Walnut"], bevel=0.003, segments=1, collection=c),
    ]
    door_w = (x1 - x0) / bays
    for k in range(bays):
        a, b = x0 + k * door_w + 0.002, x0 + (k + 1) * door_w - 0.002
        parts.append(mc.box("Unit door", (a, y1 - 0.025, 0.085), (b, y1, counter - 0.025),
                            mats["Walnut"], bevel=0.002, segments=1, collection=c))
    for k in range(bays + 1):
        x = x0 + k * door_w
        parts.append(mc.box("Unit side", (x - board / 2, y0, counter), (x + board / 2, y1 - 0.06, top),
                            mats["Walnut"], bevel=0.002, segments=1, collection=c))
    shelves = (1.32, 1.86)
    for z in shelves:
        for k in range(bays):
            a, b = x0 + k * door_w + board / 2, x0 + (k + 1) * door_w - board / 2
            parts.append(mc.box("Unit shelf", (a, y0, z - board), (b, y1 - 0.06, z), mats["Walnut"],
                                bevel=0.002, segments=1, collection=c))
            # A warm strip under the shelf's front, lighting the niche below.
            parts.append(mc.box("Shelf LED", (a + 0.02, y1 - 0.11, z - board - 0.006),
                                (b - 0.02, y1 - 0.095, z - board), mats["Shelf LED"], collection=c))
            mid = Vector(((a + b) / 2, y1 - 0.1, z - board - 0.02))
            light = area_light("Niche light", mid, mid + Vector((0, -0.2, -1.0)), 2.2, b - a - 0.06,
                               0.02, colour=(1.0, 0.78, 0.55))
            light.data.shape = "RECTANGLE"
    # Under the top as well, for the top niches.
    for k in range(bays):
        a, b = x0 + k * door_w + board / 2, x0 + (k + 1) * door_w - board / 2
        parts.append(mc.box("Shelf LED", (a + 0.02, y1 - 0.11, top - board - 0.006),
                            (b - 0.02, y1 - 0.095, top - board), mats["Shelf LED"], collection=c))
        mid = Vector(((a + b) / 2, y1 - 0.1, top - board - 0.02))
        light = area_light("Niche light", mid, mid + Vector((0, -0.2, -1.0)), 2.2, b - a - 0.06, 0.02,
                           colour=(1.0, 0.78, 0.55))
        light.data.shape = "RECTANGLE"
    bay_x = [(x0 + k * door_w + board, x0 + (k + 1) * door_w - board) for k in range(bays)]
    return parts, bay_x, (counter, *shelves)


def sideboard(mats, y_mid, length, c):
    """A low walnut sideboard on brass legs against the right wall."""
    depth, low, high = 0.45, 0.18, 0.74
    x1, x0 = HALF_W - 0.01, HALF_W - 0.01 - depth
    y0, y1 = y_mid - length / 2, y_mid + length / 2
    parts = [mc.box("Sideboard body", (x0 + 0.02, y0, low), (x1, y1, high - 0.02), mats["Felt"],
                    collection=c),
             mc.box("Sideboard top", (x0 - 0.01, y0 - 0.01, high - 0.025), (x1, y1 + 0.01, high),
                    mats["Walnut"], bevel=0.004, segments=1, collection=c)]
    doors = 3
    w = length / doors
    for k in range(doors):
        a, b = y0 + k * w + 0.002, y0 + (k + 1) * w - 0.002
        parts.append(mc.box("Sideboard door", (x0, a, low + 0.005), (x0 + 0.022, b, high - 0.03),
                            mats["Walnut"], bevel=0.002, segments=1, collection=c))
        parts.append(mc.box("Sideboard pull", (x0 - 0.012, (a + b) / 2 - 0.08, high - 0.09),
                            (x0, (a + b) / 2 + 0.08, high - 0.08), mats["Brass"], collection=c))
    for x in (x0 + 0.06, x1 - 0.06):
        for y in (y0 + 0.08, y1 - 0.08):
            parts.append(mc.cylinder("Sideboard leg", (x, y, low / 2), 0.014, low, mats["Brass"],
                                     16, c))
    return mc.join(parts, "Sideboard"), high


# How far the unit under the screen reaches either side, and its top.
UNIT_HALF, UNIT_TOP = 2.2, 0.36


def media_unit(mats, c):
    """A long, low walnut unit under the screen, nearly as wide as the slats:
    a drawer in its middle, a cupboard at each end and an open bay between,
    lit like the wall unit's niches."""
    depth, low, board = 0.46, 0.10, 0.026
    y1 = FRONT_Y - 0.036
    y0 = y1 - depth
    half, top = UNIT_HALF, UNIT_TOP
    parts = [
        mc.box("Media plinth", (-half + 0.08, y0 + 0.10, 0.0), (half - 0.08, y1, low), mats["Felt"], collection=c),
        mc.box("Media back", (-half + 0.01, y1 - 0.012, low), (half - 0.01, y1, top - board), mats["Walnut"],
               collection=c),
        mc.box("Media top", (-half, y0, top - board), (half, y1, top), mats["Walnut"], bevel=0.004, segments=1,
               collection=c),
        mc.box("Media floor", (-half, y0, low), (half, y1, low + board), mats["Walnut"], bevel=0.004, segments=1,
               collection=c),
    ]
    edges = (-half, -1.42, -0.62, 0.62, 1.42, half)
    for k, x in enumerate(edges):
        a = x - board / 2 if 0 < k < len(edges) - 1 else (x if k == 0 else x - board)
        parts.append(mc.box("Media side", (a, y0, low + board), (a + board, y1 - 0.012, top - board),
                            mats["Walnut"], collection=c))
    for k, (a, b) in enumerate(zip(edges, edges[1:])):
        a, b = a + board, b - board
        if k in (0, 2, 4):
            parts.append(mc.box("Media front", (a - 0.008, y0 + 0.004, low + board + 0.003),
                                (b + 0.008, y0 + 0.024, top - board - 0.012), mats["Walnut"], bevel=0.002,
                                segments=1, collection=c))
            mid = (a + b) / 2
            parts.append(mc.box("Media pull", (mid - 0.09, y0 - 0.008, top - board - 0.045),
                                (mid + 0.09, y0 + 0.006, top - board - 0.036), mats["Brass"], collection=c))
        else:
            parts.append(mc.box("Shelf LED", (a + 0.02, y0 + 0.03, top - board - 0.006),
                                (b - 0.02, y0 + 0.045, top - board), mats["Unit LED"], collection=c))
            at = Vector(((a + b) / 2, y0 + 0.05, top - board - 0.02))
            light = area_light("Unit light", at, at + Vector((0, 0.5, -0.6)), 1.2, b - a - 0.06, 0.02,
                               colour=(1.0, 0.78, 0.55))
            light.data.shape = "RECTANGLE"
    unit = mc.join(parts, "Media unit")
    # In and out of the bays' light, and round the lamp's.
    cut(unit, 0, *(x + side * 0.03 for x in edges for side in (-1, 1)), *np.arange(-half + 0.1, half, 0.1))
    cut(unit, 1, *np.arange(y0 + 0.05, y1, 0.1))
    cut(unit, 2, low + board + 0.02, (low + top) / 2, top - board - 0.02)
    return unit


def cut(obj, axis, *places, beyond=-math.inf):
    """Cuts `obj`'s faces across `axis` at each of `places`, only those further
    right than `beyond`: how much of the light on a surface is a lamp's
    (make_cinema.lamp_share) is said at its corners."""
    normal = Vector([float(k == axis) for k in range(3)])
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    for at in places:
        faces = [f for f in bm.faces if f.calc_center_median().x > beyond]
        geom = [*faces, *{e for f in faces for e in f.edges}, *{v for f in faces for v in f.verts}]
        bmesh.ops.bisect_plane(bm, geom=geom, plane_co=normal * at, plane_no=normal)
    bm.to_mesh(obj.data)
    bm.free()


def turntable(mats, x, y, z, c):
    """A record player with a record on it."""
    parts = [mc.box("Turntable", (x - 0.21, y - 0.16, z + 0.008), (x + 0.21, y + 0.16, z + 0.062),
                    mats["Walnut"], bevel=0.004, segments=1, collection=c)]
    for dx in (-0.17, 0.17):
        for dy in (-0.12, 0.12):
            parts.append(mc.cylinder("Turntable foot", (x + dx, y + dy, z + 0.005), 0.018, 0.01, mats["Felt"], 12, c))
    for name, r, low, high, mat in (("Platter", 0.150, 0.062, 0.070, "Wire"), ("Record", 0.146, 0.070, 0.0735, "Vinyl"),
                                    ("Label", 0.048, 0.0735, 0.0745, "Label")):
        parts.append(mc.cylinder(name, (x - 0.04, y, z + (low + high) / 2), r, high - low, mats[mat], 48, c))
    parts.append(mc.cylinder("Tonearm base", (x + 0.16, y + 0.10, z + 0.075), 0.022, 0.026, mats["Wire"], 20, c))
    arm = mc.box("Tonearm", (-0.004, -0.21, -0.004), (0.004, 0.0, 0.004), mats["Wire"], collection=c)
    arm.data.transform(Matrix.Translation((x + 0.16, y + 0.10, z + 0.086)) @ Matrix.Rotation(math.radians(-24), 4, "Z"))
    parts.append(arm)
    return mc.join(parts, "Turntable")


def media_things(mats, add, c):
    """What stands on the unit and in it. In front of the largest screen
    nothing is high enough to hide its edge from the sofa."""
    y1, top = FRONT_Y - 0.036, UNIT_TOP
    add(mc.box("Soundbar", (-0.58, y1 - 0.22, top + 0.004), (0.58, y1 - 0.12, top + 0.066), mats["Speaker cloth"],
               bevel=0.012, segments=3, collection=c))
    add(turntable(mats, -1.35, y1 - 0.27, top, c))
    add(book_stack(mats, 1.42, y1 - 0.24, top, 8, c))
    # At its ends, past the screen.
    add(place(vase(1), (-2.05, y1 - 0.20), 0, bottom=top))
    add(place(vase(3), (-1.90, y1 - 0.28), 25, bottom=top, scale=0.8))
    x, y = 2.02, y1 - 0.22
    add(mc.cylinder("Mushroom lamp foot", (x, y, top + 0.008), 0.065, 0.016, mats["Brass"], 32, c))
    add(mc.cylinder("Mushroom lamp stem", (x, y, top + 0.11), 0.013, 0.20, mats["Brass"], 16, c))
    dome = bmesh.new()
    bmesh.ops.create_uvsphere(dome, u_segments=40, v_segments=20, radius=0.125)
    bmesh.ops.bisect_plane(dome, geom=dome.verts[:] + dome.edges[:] + dome.faces[:], plane_co=(0, 0, 0),
                           plane_no=(0, 0, -1), clear_outer=True)
    bmesh.ops.transform(dome, verts=dome.verts[:],
                        matrix=Matrix.Translation((x, y, top + 0.20)) @ Matrix.Diagonal((1, 1, 0.8, 1)))
    # One sheet: an inner side would show through it.
    add(mc.to_object("Mushroom lamp shade", dome, [mats["Opal"]], c, smooth=True))
    point_light("Mushroom lamp", Vector((x, y, top + 0.19)), 6.0, 0.03)
    # The open bays: an amplifier, and a games console with its controller.
    shelf = 0.127
    amp = [mc.box("Amplifier", (-1.24, y1 - 0.38, shelf + 0.01), (-0.80, y1 - 0.06, shelf + 0.125), mats["Steel"],
                  bevel=0.003, segments=1, collection=c)]
    for dx, r in ((0.06, 0.012), (0.10, 0.012), (0.14, 0.012), (0.36, 0.030)):
        knob = mc.cylinder("Knob", (0, 0, 0), r, 0.018, mats["Wire"], 24, c)
        knob.data.transform(Matrix.Translation((-1.24 + dx, y1 - 0.388, shelf + 0.066))
                            @ Matrix.Rotation(math.pi / 2, 4, "X"))
        amp.append(knob)
    add(mc.join(amp, "Amplifier"))
    add(mc.box("Games console", (0.76, y1 - 0.36, shelf), (1.06, y1 - 0.08, shelf + 0.062), mats["Console white"],
               bevel=0.012, segments=3, collection=c))
    add(mc.box("Games console middle", (0.759, y1 - 0.362, shelf + 0.026), (1.061, y1 - 0.082, shelf + 0.036),
               mats["Frame"], collection=c))
    pad = [mc.box("Gamepad", (1.16, y1 - 0.36, shelf), (1.27, y1 - 0.29, shelf + 0.035), mats["Console white"],
                  bevel=0.012, segments=3, collection=c)]
    for gx in (1.165, 1.265):
        pad.append(mc.cylinder("Gamepad grip", (gx, y1 - 0.365, shelf + 0.018), 0.022, 0.034, mats["Console white"],
                               20, c))
    for gx, gy in ((1.19, -0.335), (1.24, -0.335)):
        pad.append(mc.cylinder("Gamepad stick", (gx, y1 + gy, shelf + 0.039), 0.009, 0.012, mats["Frame"], 14, c))
    add(mc.join(pad, "Gamepad"))


def hung_photo(name, trim):
    """Poly Haven's hanging frame with a photograph from art/ in it."""
    frame = import_model("hanging_picture_frame_01")
    mesh = frame.data
    art = next(i for i, m in enumerate(mesh.materials) if m and "artwork" in m.name)
    faces = [p for p in mesh.polygons if p.material_index == art]
    corners = [mesh.vertices[mesh.loops[li].vertex_index].co for p in faces
               for li in p.loop_indices]
    x0, x1 = min(v.x for v in corners), max(v.x for v in corners)
    z0, z1 = min(v.z for v in corners), max(v.z for v in corners)
    mesh.materials[art] = photo_material(f"Photo {name}",
                                         photograph(name, (x1 - x0) / (z1 - z0), trim))
    # The photograph across the whole picture, seen from the front (-y).
    uv = mesh.uv_layers["UVMap"].data
    for p in faces:
        for li in p.loop_indices:
            v = mesh.vertices[mesh.loops[li].vertex_index].co
            uv[li].uv = ((v.x - x0) / (x1 - x0), (v.z - z0) / (z1 - z0))
    # The photograph now overlaps the frame's own pieces: spread apart for
    # baking.
    frame["repack"] = True
    return frame


# A coat_rail peg: its radius and its knob's, how far its middle stands from
# the wall, and how far it tips up, in degrees.
PEG_RADIUS, PEG_KNOB, PEG_MIDDLE, PEG_TILT = 0.011, 0.017, 0.095, 10.0


def coat_rail(mats, y0, y1, z, c):
    """A walnut rail on the right wall with brass pegs, by the door."""
    parts = [mc.box("Coat rail", (HALF_W - 0.03, y0, z - 0.05), (HALF_W, y1, z + 0.05),
                    mats["Walnut"], bevel=0.004, segments=1, collection=c)]
    pegs = []
    for k in range(4):
        y = y0 + (k + 0.5) * (y1 - y0) / 4
        peg = mc.cylinder("Coat peg", (0.0, 0.0, 0.0), PEG_RADIUS, 0.13, mats["Brass"], 16, c)
        knob = mc.cylinder("Coat peg knob", (0.0, 0.0, 0.065), PEG_KNOB, 0.012, mats["Brass"], 16, c)
        # Out from the wall, tipped a little up.
        turn = (Matrix.Translation((HALF_W - PEG_MIDDLE, y, z))
                @ Matrix.Rotation(math.radians(PEG_TILT - 90), 4, "Y"))
        for o in (peg, knob):
            o.data.transform(turn)
        parts += [peg, knob]
        pegs.append(Vector((HALF_W, y, z)))
    return mc.join(parts, "Coat rail"), pegs


def picture_light(mats, y, z, c):
    """A brass picture light over a print on the right wall, lighting it."""
    x = HALF_W - 0.09
    bar = mc.cylinder("Picture light", (x, y, z), 0.018, 0.34, mats["Brass"], 24, c)
    bar.data.transform(Matrix.Translation((x, y, z)) @ Matrix.Rotation(math.radians(90), 4, "X")
                       @ Matrix.Translation((-x, -y, -z)))
    arm = mc.box("Picture light arm", (x, y - 0.008, z - 0.008), (HALF_W, y + 0.008, z + 0.008),
                 mats["Brass"], collection=c)
    at = Vector((x - 0.01, y, z - 0.03))
    light = area_light("Picture light", at, Vector((HALF_W, y, z - 0.5)), 3.0, 0.3, 0.03,
                       colour=(1.0, 0.8, 0.6))
    light.data.shape = "RECTANGLE"
    return mc.join([bar, arm], "Picture light")


def build_decor(mats, add, c):
    """What makes it lived in: a walnut wall unit and a print over a console
    on the back wall, a sideboard under the photographs on the right wall, a
    clock, a coat by the door, money trees in two corners."""

    def books(first, last, most):
        return import_model("book_encyclopedia_set_01",
                            pick=[f"book{k:02}" for k in range(first, last + 1)], most=most)

    parts, bays, levels = walnut_unit(mats, -3.25, -0.75, c)
    for part in parts:
        add(part)
    sy = BACK_Y + 0.22

    def niche(item, bay, level, yaw=0.0, along=0.5, scale=1.0):
        a, b = bays[bay]
        return add(place(item, (a + along * (b - a), sy), yaw, bottom=levels[level] + 0.001,
                         scale=scale))

    # A few chosen things a niche, not filled.
    niche(vase(2), 0, 0, along=0.35)
    niche(books(1, 9, 3500), 0, 1, 180, along=0.45)
    niche(import_model("standing_picture_frame_01"), 0, 2, 165)
    niche(book_stack(mats, 0, 0, 0, 175, c), 1, 0, along=0.4)
    niche(vase(4), 1, 1, along=0.55)
    niche(books(10, 20, 4000), 1, 2, 180)
    niche(import_model("potted_plant_04", most=4000), 2, 0, along=0.5)
    niche(vase(1), 2, 1, along=0.4, scale=0.8)
    niche(book_stack(mats, 0, 0, 0, 190, c), 2, 2, along=0.5)
    niche(books(3, 10, 3000), 3, 0, 180, along=0.4)
    niche(import_model("standing_picture_frame_02"), 3, 0, 200, along=0.85)
    niche(vase(3), 3, 1, along=0.5)
    niche(import_model("wooden_bowl_01", most=2500), 3, 2, along=0.5)
    # The print over a marble-topped console.
    print_x = 0.45
    add(console(mats, print_x, BACK_Y + 0.19, 1.5, c)[0])
    for part in framed_print(mats, Vector((print_x, BACK_Y + 0.005, 1.62)), 1.45, 1.0, c):
        add(part)
    top = 0.78
    add(place(vase(4), (print_x - 0.55, BACK_Y + 0.2), 0,
              bottom=top))
    add(place(import_model("bronze_whale_statue"), (print_x - 0.05, BACK_Y + 0.2), 95, bottom=top,
              scale=0.27))
    add(place(import_model("standing_picture_frame_02"), (print_x + 0.55, BACK_Y + 0.22), 200,
              bottom=top))
    add(book_stack(mats, print_x + 0.25, BACK_Y + 0.19, top, 3, c))
    # The right wall: a sideboard under the photographs, each one lit.
    board, high = sideboard(mats, -0.1, 1.9, c)
    add(board)
    bx = HALF_W - 0.24
    lamp_base = mc.cylinder("Sideboard lamp base", (bx, -0.82, high + 0.17), 0.06, 0.34,
                            mats["Brass"], 32, c)
    add(lamp_base)
    add(lamp_shade("Sideboard lamp shade", (bx, -0.82, high + 0.43), 0.16, 0.22, mats, c))
    point_light("Sideboard lamp", Vector((bx, -0.82, high + 0.4)), 16.0, 0.04)
    add(place(vase(2), (bx, -0.25), 0, bottom=high))
    add(place(vase(4), (bx + 0.02, -0.05), 0, bottom=high,
              scale=0.8))
    add(book_stack(mats, bx, 0.35, high, 85, c))
    add(place(import_model("wooden_bowl_01", most=2500), (bx, 0.62), 0, bottom=high))
    for y in (-0.55, 0.35):
        add(picture_light(mats, y, 1.97, c))
    add(place(import_model("wall_clock"), (HALF_W - 0.03, 1.55), -90, bottom=1.6))
    # A coat, a hat and a scarf on a rail in the corner by the door, behind
    # it when it opens.
    rail, pegs = coat_rail(mats, -2.725, -1.725, 1.72, c)
    add(rail)
    for part in coat(mats, pegs[0], 0.11, COAT_CHARCOAL, c):
        add(part)
    for part in hat_and_scarf(pegs[2], pegs[3]):
        add(part)
    # Money trees in the corner by the window and the front-right corner.
    add(place(import_model("pachira_aquatica_01", pick=("_c",)), (-2.95, -1.95), 60, bottom=0.36))
    add(mc.cylinder("Planter", (-2.95, -1.95, 0.18), 0.2, 0.36, mats["Planter"], 48, c))
    add(place(import_model("pachira_aquatica_01", pick=("_a",)), (2.7, 2.55), 140, bottom=0.34))
    add(mc.cylinder("Planter", (2.7, 2.55, 0.17), 0.19, 0.34, mats["Planter"], 48, c))
    add(downlights(mats, c))


def build_furniture(mats, c):
    objs = []

    def add(obj):
        for col in list(obj.users_collection):
            col.objects.unlink(obj)
        c.objects.link(obj)
        objs.append(obj)
        return obj

    for part in couch():
        add(part)
    table = add(place(import_model("coffee_table_round_01"), (0.0, 0.55), 0))
    top = surfaces(table, 0.0, 0.55)[-1]
    add(place(import_model("wooden_bowl_01", most=2500), (-0.2, 0.5), 0, bottom=top))
    add(place(import_model("potted_plant_04", most=4000), (0.22, 0.68), 30, bottom=top))
    add(book_stack(mats, 0.1, 0.38, top, -12, c))
    add(media_unit(mats, c))
    media_things(mats, add, c)
    add(place(import_model("mid_century_lounge_chair"), (2.15, 0.9), -40))
    add(place(import_model("Ottoman_01"), (1.55, 0.15), -40))
    add(side_table(mats, -1.85, SOFA_FRONT - 0.5, 0.55, c))
    tree = place(import_model("pachira_aquatica_01", pick=("_d",)), (-2.75, FRONT_Y - 0.55), 20,
                 bottom=0.42)
    add(tree)
    add(mc.cylinder("Planter", (-2.75, FRONT_Y - 0.55, 0.22), 0.24, 0.44, mats["Planter"], 48, c))
    for y, name, trim in ((0.35, "stieglitz_flatiron.jpg", 0.025),
                          (-0.55, "stieglitz_fifth_avenue.jpg", 0.02)):
        add(place(hung_photo(name, trim), (HALF_W - 0.02, y), -90, bottom=1.05))
    rug = mc.box("Rug", (-1.55, -0.6, 0.0), (1.55, 1.75, 0.012), mats["Rug"], bevel=0.004,
                 segments=1, collection=c)
    cut(rug, 0, *np.arange(-1.2, 1.3, 0.3))
    cut(rug, 1, *np.arange(-0.3, 1.6, 0.3))
    add(rug)
    lamp, shade = floor_lamp(mats, 1.62, SOFA_FRONT - 0.85, c)
    add(lamp)
    add(shade)
    base, tshade = table_lamp(mats, -1.85, SOFA_FRONT - 0.5, 0.55, c)
    add(base)
    add(tshade)
    build_screens(mats)
    screen_glow()
    build_decor(mats, add, c)
    return objs


def screen_glow():
    """A soft light from the screen, as a television's lights the sofa's
    front at night: every lamp is behind or beside it."""
    at = Vector((0.0, SCREEN_Y - 0.15, SCREEN_BOTTOM + SCREEN_H / 2))
    light = area_light("Screen glow", at, Vector((0.0, EYE.y, EYE.z - 0.3)), 45.0, SCREEN_W,
                       SCREEN_H, colour=(0.85, 0.9, 1.0))
    light.data.shape = "RECTANGLE"
    return light


def build_screens(mats):
    """The screen in each size: a slim black panel on the front wall, each in
    the Screens collection. Medium's face is "Screen", for previews."""
    c = bpy.data.collections.new("Screens")
    bpy.context.scene.collection.children.link(c)
    for k, (width, bottom) in enumerate(SCREENS):
        height = width * 9 / 16
        x0, x1 = -width / 2, width / 2
        z0, z1 = bottom, bottom + height
        mc.box(f"Screen frame {k}", (x0 - 0.012, SCREEN_Y, z0 - 0.012),
               (x1 + 0.012, FRONT_Y - 0.036, z1 + 0.012), mats["Frame"], bevel=0.003, segments=1,
               collection=c)
        plane("Screen" if k == MEDIUM else f"Screen {k}",
              [(x0, SCREEN_Y - 0.001, z0), (x1, SCREEN_Y - 0.001, z0),
               (x1, SCREEN_Y - 0.001, z1), (x0, SCREEN_Y - 0.001, z1)], mats["Screen"], c)
        if k != MEDIUM:
            for name in (f"Screen frame {k}", f"Screen {k}"):
                bpy.data.objects[name].hide_render = True


# ------------------------------------------------------------------ preview


def preview(out, frame, wanted, samples):
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    mc.use_gpu(scene)
    scene.cycles.samples = samples
    scene.cycles.use_denoising = True
    scene.cycles.max_bounces = 8
    scene.render.resolution_x, scene.render.resolution_y = 1600, 1000
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.exposure = 0.6
    scene.world = bpy.data.worlds.new("Night")
    scene.world.color = (0.0, 0.0, 0.0)
    screen = bpy.data.objects["Screen"]
    if frame:
        film = bpy.data.materials.new("Film")
        film.use_nodes = True
        nodes, links, bsdf = mc.nodes_of(film)
        image = nodes.new("ShaderNodeTexImage")
        image.image = bpy.data.images.load(str(frame))
        tc = nodes.new("ShaderNodeTexCoord")
        sep = nodes.new("ShaderNodeSeparateXYZ")
        comb = nodes.new("ShaderNodeCombineXYZ")
        links.new(tc.outputs["Generated"], sep.inputs["Vector"])
        links.new(sep.outputs["X"], comb.inputs["X"])
        links.new(sep.outputs["Z"], comb.inputs["Y"])
        links.new(comb.outputs["Vector"], image.inputs["Vector"])
        bsdf.inputs["Base Color"].default_value = (0, 0, 0, 1)
        links.new(image.outputs["Color"], bsdf.inputs["Emission Color"])
        bsdf.inputs["Emission Strength"].default_value = 1.2
        screen.data.materials[0] = film
    cam = mc.link(bpy.data.objects.new("Eye", bpy.data.cameras.new("Eye")))
    cam.data.lens_unit = "FOV"
    cam.data.angle = math.radians(92)
    cam.data.clip_start = 0.05
    scene.camera = cam
    centre = Vector((0.0, SCREEN_Y, SCREEN_BOTTOM + SCREEN_H / 2))
    level = Vector((0.0, centre.y, EYE.z))
    shots = [
        ("seat", EYE, level, 0.08),
        ("window", EYE, EYE + Vector((-1.0, 0.35, -0.05)), 0.0),
        ("right", EYE, EYE + Vector((1.0, 0.5, -0.1)), 0.0),
        ("room", Vector((2.6, -2.6, 1.9)), Vector((-0.8, 1.2, 0.9)), 0.0),
        ("back", EYE, EYE + Vector((0.3, -1.0, 0.05)), 0.0),
        ("back-left", EYE, EYE + Vector((-0.8, -1.0, 0.0)), 0.0),
        ("back-right", EYE, EYE + Vector((0.9, -0.7, 0.0)), 0.0),
        ("coats", Vector((2.0, -1.0, 1.45)), Vector((3.3, -2.3, 1.3)), 0.0),
        ("behind", Vector((0.6, 2.3, 1.7)), Vector((-0.4, -3.0, 1.1)), 0.0),
        ("down", EYE, EYE + Vector((0, 0.9, -1.0)), 0.0),
    ]
    for name, at, look, shift in shots:
        if wanted and name not in wanted:
            continue
        cam.location = at
        cam.rotation_euler = (look - at).to_track_quat("-Z", "Y").to_euler()
        cam.data.shift_y = shift
        scene.render.filepath = str(out / f"den-{name}.png")
        bpy.ops.render.render(write_still=True)
        print("Rendered", scene.render.filepath, flush=True)


# ------------------------------------------------------------------- export

# Stays lit with the room's lights down: the city outside.
GLOW = {"City"}
# The lamps that go out altogether with the lights down, and what glows of
# them: the ceiling lights, and the TV unit's own, as right under the picture
# even what is left of the others' light would draw the eye.
OUT_LAMPS = ("Downlight", "Unit light", "Mushroom lamp")
OUT_GLOWS = ("Downlight lens", "Unit LED", "Opal")
# How much of the others' light stays on the unit and beside it, next to the
# picture: all of it again from the second distance to the wall, metres.
BY_THE_PICTURE, BY_THE_WALL = 0.4, (0.55, 1.2)
# The tiling patterns laid over the baked textures (make_cinema.DETAIL).
DETAIL = {
    "Rug": (mc.CARPET, 0.5, 0.3),
    "sofa_Cloth": (mc.WOVEN, 0.25, 0.2),
}
# The share of the room's texture height the city takes, along its top.
CITY_SHARE = 0.2


def uv_layers(obj, names):
    for name in names:
        if name not in obj.data.uv_layers:
            obj.data.uv_layers.new(name=name)


def surface_area(obj):
    return sum(p.area for p in obj.data.polygons) or 1e-6


def atlas_uvs(objs, padding=0.003):
    """Lays out the furniture's texture: each model keeps its own unwrap
    and what is made here gets one, each in a square of the atlas sized by
    its surface area (or its own "side"), packed in shelves."""
    cells = []
    for obj in objs:
        mesh = obj.data
        atlas = mesh.uv_layers["Atlas"]
        own = mesh.uv_layers["UVMap"]
        if obj.get("unwrapped"):
            for a, o in zip(atlas.data, own.data):
                a.uv = o.uv
            if obj.get("repack"):
                # Its pieces overlap where its texture repeats: spread them,
                # with room between them for the bake's filled margins.
                mesh.uv_layers.active = atlas
                mc.select([obj], obj)
                bpy.ops.object.mode_set(mode="EDIT")
                bpy.ops.mesh.select_all(action="SELECT")
                bpy.ops.uv.select_all(action="SELECT")
                bpy.ops.uv.pack_islands(margin=0.01, rotate=True)
                bpy.ops.object.mode_set(mode="OBJECT")
                atlas = obj.data.uv_layers["Atlas"]
        else:
            mesh.uv_layers.active = atlas
            mc.unwrap([obj], 0.004)
            # Unwrapping replaces the mesh's layers: look them up again.
            atlas = obj.data.uv_layers["Atlas"]
        us = [l.uv.x for l in atlas.data]
        vs = [l.uv.y for l in atlas.data]
        lo = Vector((min(us), min(vs)))
        size = max(max(us) - lo.x, max(vs) - lo.y, 1e-6)
        for l in atlas.data:
            l.uv = (l.uv - lo) / size
        cells.append([obj, obj.get("side") or math.sqrt(surface_area(obj))])
    cells.sort(key=lambda c: -c[1])

    def shelves(scale):
        placed, x, y, row = [], 0.0, 0.0, 0.0
        for obj, side in cells:
            d = side * scale
            if x + d > 1.0:
                x, y, row = 0.0, y + row + padding, 0.0
            placed.append((obj, x, y, d))
            x += d + padding
            row = max(row, d)
        return placed if y + row <= 1.0 else None

    lo, hi = 0.0, 1.0 / max(side for _, side in cells)
    while shelves(hi) is not None:
        hi *= 2
    for _ in range(40):
        mid = (lo + hi) / 2
        lo, hi = (mid, hi) if shelves(mid) is not None else (lo, mid)
    for obj, x, y, d in shelves(lo):
        # The least things have squares hardly wider than two margins.
        margin = min(padding, d / 4)
        inner = d - 2 * margin
        for l in obj.data.uv_layers["Atlas"].data:
            l.uv = (x + margin + l.uv.x * inner, y + margin + l.uv.y * inner)
        obj.data.uv_layers.active = obj.data.uv_layers["Atlas"]


def city_uvs(obj):
    """The city band laid flat along the top of the texture: across by
    direction from the eyes, up by height."""
    mesh = obj.data
    uv = mesh.uv_layers.active.data
    angles = []
    for loop in mesh.loops:
        d = mesh.vertices[loop.vertex_index].co - EYE
        angles.append((math.atan2(d.y, d.x) % (2 * math.pi), math.atan2(d.z, d.xy.length)))
    lo_a, hi_a = min(a for a, _ in angles), max(a for a, _ in angles)
    lo_e, hi_e = min(e for _, e in angles), max(e for _, e in angles)
    for loop, (a, e) in zip(uv, angles):
        loop.uv = ((hi_a - a) / (hi_a - lo_a) * 0.99 + 0.005,
                   1.0 - CITY_SHARE + 0.005 + (e - lo_e) / (hi_e - lo_e) * (CITY_SHARE - 0.01))


def out_lamps(on):
    """Lights OUT_LAMPS or puts them out."""
    for light in LIGHTS:
        if light.name.split(".")[0] in OUT_LAMPS:
            light.hide_render = not on
    for name in OUT_GLOWS:
        glow = mc.nodes_of(bpy.data.materials[name])[2].inputs["Emission Strength"]
        if not on:
            bpy.data.materials[name]["lit"] = glow.default_value
        glow.default_value = bpy.data.materials[name]["lit"] if on else 0.0


def out_share(obj, lit, dark):
    """For each corner of `obj`'s faces, how much of its light goes out with
    the room's, of 255: all of OUT_LAMPS', from the textures `lit` and `dark`
    baked with and without them, and by the picture some of the rest. `dark`
    is needed no more."""
    share = mc.lamp_share(obj, mc.light_shown(mc.picture(lit)), mc.light_shown(mc.picture(dark)))
    dark.unlink()
    back = [FRONT_Y - (obj.matrix_world @ v.co).y for v in obj.data.vertices]
    back = np.array([back[loop.vertex_index] for loop in obj.data.loops])
    kept = 1.0 - share / 255
    kept *= np.interp(back, BY_THE_WALL, (BY_THE_PICTURE, 1.0))
    return np.round((1.0 - kept) * 255).astype(int)


def export(out, samples, check_dir=None):
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    mc.use_gpu(scene)
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.exposure = 0.6
    scene.world = bpy.data.worlds.new("Night")
    scene.world.color = (0.0, 0.0, 0.0)
    mc.origin = lambda: EYE.copy()
    mc.GLOW, mc.OUT, mc.WHITE, mc.BENDS = GLOW, {"Downlight lens"}, set(), set()
    mc.DETAIL = DETAIL
    room = bpy.data.collections["Room"]
    city = bpy.data.objects["City"]
    shell = mc.join([o for o in room.objects if o.type == "MESH" and o is not city], "Shell")
    furniture = []
    for o in list(bpy.data.collections["Furniture"].objects):
        if o.type != "MESH":
            continue
        if not o.data.polygons:
            print("Leaving out", o.name, "with no faces", flush=True)
            bpy.data.objects.remove(o, do_unlink=True)
            continue
        furniture.append(o)
    sofa_parts = [o for o in furniture if o.get("sofa")]
    furniture = [o for o in furniture if not o.get("sofa")]
    screens = []
    for k in range(len(SCREENS)):
        parts = [bpy.data.objects[f"Screen frame {k}"],
                 bpy.data.objects["Screen" if k == MEDIUM else f"Screen {k}"]]
        for o in parts:
            o.hide_render = False
        screens.append(mc.join(parts, f"Screen panel {k}"))
    for o in furniture + screens:
        uv_layers(o, ("UVMap", "Atlas"))
    atlas_uvs(furniture + screens)
    props = mc.join(furniture, "Props")
    for o in sofa_parts:
        uv_layers(o, ("UVMap", "Atlas"))
    atlas_uvs(sofa_parts)
    sofa = mc.join(sofa_parts, "Sofa")
    sofa.data.uv_layers.active = sofa.data.uv_layers["Atlas"]
    sofa.data.uv_layers["UVMap"].active_render = True
    bpy.context.view_layer.update()
    # The room's own texture: the shell below, the city along the top.
    mc.unwrap([shell], 0.002)
    for loop in shell.data.uv_layers.active.data:
        loop.uv = (loop.uv.x, loop.uv.y * (1.0 - CITY_SHARE))
    uv_layers(city, ("UVMap",))
    city.data.uv_layers.active = city.data.uv_layers["UVMap"]
    city_uvs(city)
    shell = mc.join([shell, city], "Shell")
    # The furniture's: a second map, leaving the models' own for their
    # textures.
    props.data.uv_layers.active = props.data.uv_layers["Atlas"]
    props.data.uv_layers["UVMap"].active_render = True
    # The walls as they are with no screen on them: none of the sizes casts
    # its shadow on the others' walls.
    for o in screens:
        o.hide_render = True
    mc.baked("Shell", 4096, [(shell, ())], samples, out / "cinema-hall.jpg", 95)
    out_lamps(False)
    mc.baked("Shell dark", mc.SHARE, [(shell, ())], 64, out / "shell-dark.jpg", 95, margin=2)
    for o in screens:
        o.hide_render = False
    mc.baked("Props dark", mc.SHARE, [(props, ())], 64, out / "props-dark.jpg", 95, margin=2)
    mc.baked("Sofa dark", mc.SHARE, [(sofa, ())], 64, out / "sofa-dark.jpg", 95, margin=2)
    out_lamps(True)
    mc.baked("Props", 4096, [(props, ()), *((o, ()) for o in screens)], samples,
             out / "props.jpg", 95)
    # Seen close: wide filled margins, so shrinking the texture with
    # distance never blends the empty space between pieces into a seam.
    mc.baked("Sofa", 4096, [(sofa, ())], samples, out / "near.jpg", 95, margin=32)
    shell_gone = out_share(shell, out / "cinema-hall.jpg", out / "shell-dark.jpg")
    props_gone = out_share(props, out / "props.jpg", out / "props-dark.jpg")
    sofa_gone = out_share(sofa, out / "near.jpg", out / "sofa-dark.jpg")
    records = [
        mc.mesh_record(shell, 0, 0, 0.0, 1e9, [tuple(EYE)], True, shell_gone),
        mc.mesh_record(props, 1, 0, 0.0, 1e9, [tuple(EYE)], True, props_gone),
        *(mc.mesh_record(o, 1, 0, 0.0, 1e9, [tuple(EYE)], True) for o in screens),
        mc.mesh_record(sofa, 2, 0, 0.0, 1e9, [tuple(EYE)], True, sofa_gone),
    ]
    # The player's textures: cinema-hall.jpg, props.jpg, near.jpg, then
    # detail.png.
    mc.detail_texture(out / "detail.png")
    (out / "cinema.bin").write_bytes(
        b"FPXC" + struct.pack("<III", 4, len(records), 3) + b"".join(records))
    params = {
        "screen_width": SCREEN_W,
        "screen_height": SCREEN_H,
        "screen_center": list(mc.to_player(Vector((0.0, SCREEN_Y, SCREEN_BOTTOM + SCREEN_H / 2)))),
        "max_curvature": 0.0,
        "seats": [list(mc.to_player(EYE))],
        # Each size's panel is the mesh after the shell and the furniture.
        "screens": [
            {"width": width, "height": width * 9 / 16,
             "center": list(mc.to_player(Vector((0.0, SCREEN_Y, bottom + width * 9 / 32)))),
             "mesh": 2 + k}
            for k, (width, bottom) in enumerate(SCREENS)
        ],
        # Nothing comes nearer your eyes, even slouched on the sofa. Any less,
        # and the clock's back, 2 mm behind its face, shows through it.
        "near": 0.2,
        # Where the walls are, for placing the sound's speakers: the side
        # walls at ±side_wall_x, the back wall and the ceiling.
        "side_wall_x": HALF_W,
        "back_wall_z": round(mc.to_player(Vector((0.0, BACK_Y, 0.0)))[2], 3),
        "ceiling_y": round(mc.to_player(Vector((0.0, 0.0, CEILING)))[1], 3),
    }
    (out / "params.json").write_text(json.dumps(params, indent=2) + "\n")
    print("Exported to", out, flush=True)
    if check_dir:
        check(out, check_dir, shell, props, sofa)


def check(out, check_dir, shell, props, sofa):
    """Renders the views from the sofa as the player draws the room: only the
    baked textures, each surface's light as baked."""
    scene = bpy.context.scene
    for obj, image, uv in ((shell, "cinema-hall.jpg", "UVMap"), (props, "props.jpg", "Atlas"),
                           (sofa, "near.jpg", "Atlas")):
        m = bpy.data.materials.new(f"Baked {image}")
        m.use_nodes = True
        nodes, links = m.node_tree.nodes, m.node_tree.links
        for n in list(nodes):
            nodes.remove(n)
        coords = nodes.new("ShaderNodeUVMap")
        coords.uv_map = uv
        tex = nodes.new("ShaderNodeTexImage")
        tex.image = bpy.data.images.load(str(out / image), check_existing=False)
        links.new(coords.outputs["UV"], tex.inputs["Vector"])
        emit = nodes.new("ShaderNodeEmission")
        links.new(tex.outputs["Color"], emit.inputs["Color"])
        output = nodes.new("ShaderNodeOutputMaterial")
        links.new(emit.outputs["Emission"], output.inputs["Surface"])
        for slot in obj.material_slots:
            slot.material = m
    for light in LIGHTS:
        light.hide_render = True
    scene.cycles.samples = 4
    scene.cycles.use_denoising = False
    # The textures are already as shown: no second tone mapping.
    scene.view_settings.view_transform = "Standard"
    scene.view_settings.exposure = 0.0
    scene.render.resolution_x, scene.render.resolution_y = 1600, 1000
    cam = mc.link(bpy.data.objects.new("Check eye", bpy.data.cameras.new("Check eye")))
    cam.data.lens_unit = "FOV"
    cam.data.angle = math.radians(92)
    scene.camera = cam
    centre = Vector((0.0, SCREEN_Y, EYE.z))
    for name, look, shift in (("seat", centre, 0.08), ("window", EYE + Vector((-1.0, 0.35, -0.05)), 0.0),
                              ("right", EYE + Vector((1.0, 0.5, -0.1)), 0.0)):
        cam.location = EYE
        cam.rotation_euler = (look - EYE).to_track_quat("-Z", "Y").to_euler()
        cam.data.shift_y = shift
        scene.render.filepath = str(check_dir / f"den-baked-{name}.png")
        bpy.ops.render.render(write_still=True)


def build(models):
    """The den, lit, from the parts in the folder `models`."""
    global MODELS
    MODELS = models
    bpy.ops.wm.read_factory_settings(use_empty=True)
    mats = build_materials()
    room = bpy.data.collections.new("Room")
    furniture = bpy.data.collections.new("Furniture")
    for col in (room, furniture):
        bpy.context.scene.collection.children.link(col)
    build_shell(mats, room)
    build_furniture(mats, furniture)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--models", type=Path, required=True)
    parser.add_argument("--preview", action="store_true")
    parser.add_argument("--export", action="store_true",
                        help="bake and write the player's room files into DIR")
    parser.add_argument("--frame", type=Path, help="a 16:9 picture for the screen in previews")
    parser.add_argument("--shots", default="", help="comma-separated preview names")
    parser.add_argument("--check", type=Path,
                        help="with --export, render the baked room from the sofa into this folder")
    parser.add_argument("--samples", type=int, default=None,
                        help="path tracing samples: 128 for previews, 512 for baking")
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:])
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    build(args.models.resolve())
    if args.preview:
        preview(out, args.frame, [s for s in args.shots.split(",") if s],
                args.samples or 128)
    if args.export:
        export(out, args.samples or 512, args.check)


if __name__ == "__main__":
    main()
