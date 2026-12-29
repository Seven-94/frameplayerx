"""Builds FramePlayerX's Grand in Blender: a giant-screen cinema after the hall
under Melbourne Museum, its screen 32 m wide and 23 m high.

    blender -b --factory-startup --python tools/cinema/make_grand.py -- \\
        --out crates/fp-render/rooms/grand --export

--export bakes the hall's lighting and the film's, and writes the player's room
files into DIR; --preview renders views from the seats there instead.

The screen's size and the 461 seats are the real hall's; the rows' distances,
their curve and the walls are measured off the seating plan in its hire
brochure. The ceiling's height and the rows' rise are judged from photographs.

Blender axes: x right, y towards the screen, z up; metres. The screen's middle
is at y = 0 and the front row's floor at z = 0.
"""
import argparse
import json
import math
import sys
from pathlib import Path

import bmesh
import bpy
import numpy as np
from mathutils import Matrix, Vector

sys.path.insert(0, str(Path(__file__).resolve().parent))
import film_light as fl  # noqa: E402
import grand_seats  # noqa: E402
import make_cinema as mc  # noqa: E402

SCREEN_W, SCREEN_H, SCREEN_BOTTOM = 32.0, 23.0, -1.4
# How far the screen's edges come forward of its middle, in previews: the
# player bends a flat one, by the viewer's Curvature, up to MOST_CURVE.
SCREEN_CURVE, MOST_CURVE = 1.6, 3.0
MASKING = 0.4

# Seats in each row, front to back; the last row's are the wide ones.
SEATS = (31, 33, 35, 37, 43, 43, 43, 43, 43, 43, 42, 25)
ROWS = len(SEATS)
SEAT_PITCH, WIDE_PITCH = 0.65, 1.06
# The rows are arcs about a point in front of the screen. The front row's eyes
# are FIRST_EYE from the screen, each row ROW_PITCH behind and RISE above the
# one before.
CENTRE_Y = 12.0
FIRST_EYE, ROW_PITCH, RISE = 10.0, 1.75, 0.75
EYE_HEIGHT, EYE_BACK, LEGROOM = 1.2, 0.28, 0.75

WALL_FRONT, WALL_X, WALL_KINK = 16.75, 17.4, -10.0
CEILING, BACK_Y, PIT = 22.6, -33.6, -3.2
# The landings inside the front doors, between these radii at this height, with
# steps down to the front and up to the back.
LANDING = (25.3, 26.9, 1.9)
FRONT_STEPS, LANDING_FRONT = 22.2, 24.6
DOOR_Y = -7.6
# The walkway in front of the front row, a step below it so that its rail stays
# under the picture, and the rail's line: an arc, but no nearer the screen than
# RAIL_Y.
WALK_Z = -0.6
RAIL_R, RAIL_Y = 19.55, -6.0
# How wide the front steps are.
FLIGHT = 2.0
# The ribbed metal's ribs, and how far it stands out from the walls.
RIB_PITCH, LEDGE = 0.24, 0.12
DADO = 2.6
# The row whose eyes are the room's origin in the player, and that you start in.
START_ROW = 6


def eye_r(k):
    return CENTRE_Y + FIRST_EYE + ROW_PITCH * k


def front_r(k):
    """The front edge of row k's platform."""
    return eye_r(k) - EYE_BACK - LEGROOM


def arc_y(r, x):
    return CENTRE_Y - math.sqrt(r * r - x * x)


def row_z(k):
    return RISE * k


def half_width(k):
    pitch = WIDE_PITCH if k == ROWS - 1 else SEAT_PITCH
    return max(SEATS[k] * pitch / 2 + 0.12, 0.0)


def block_edge(r):
    """Half the seats' width at radius r: where the aisle starts."""
    k = min(max(int((r - front_r(0)) / ROW_PITCH), 0), ROWS - 1)
    return half_width(min(k, ROWS - 2))


def wall_x(y):
    t = min(max(y / WALL_KINK, 0.0), 1.0)
    return WALL_FRONT + (WALL_X - WALL_FRONT) * t


def aisle_steps():
    """The side aisles' steps: (inner radius, outer radius, height)."""
    steps = []
    low, high, z = LANDING
    n = 13
    for i in range(1, n):
        r = FRONT_STEPS + (low - FRONT_STEPS) * i / n
        steps.append((r, r + (low - FRONT_STEPS) / n, WALK_Z + (z - WALK_Z) * i / n))
    steps.append((low, high, z))
    last = front_r(ROWS - 1)
    n = round((row_z(ROWS - 1) - z) / 0.1875)
    for i in range(1, n):
        r = high + (last - high) * i / n
        steps.append((r, r + (last - high) / n, z + (row_z(ROWS - 1) - z) * i / n))
    return steps


# ---------------------------------------------------------------- materials


def panels(name, base, seam, wide, high, axes, stagger=0.5, joint=0.012, spread=0.35):
    """Boards `wide` by `high` metres with dark joints, each a little lighter
    or darker than the next, staggered from column to column. `axes` are the
    object's axes running up the board and across it."""
    m = mc.material(name, base, 0.85)
    nodes, links, bsdf = mc.nodes_of(m)
    tc = nodes.new("ShaderNodeTexCoord")
    split = nodes.new("ShaderNodeSeparateXYZ")
    join = nodes.new("ShaderNodeCombineXYZ")
    links.new(tc.outputs["Object"], split.inputs["Vector"])
    links.new(split.outputs[axes[0]], join.inputs["X"])
    links.new(split.outputs[axes[1]], join.inputs["Y"])
    brick = nodes.new("ShaderNodeTexBrick")
    brick.offset = stagger
    brick.offset_frequency = 2
    brick.inputs["Scale"].default_value = 1.0
    brick.inputs["Brick Width"].default_value = high
    brick.inputs["Row Height"].default_value = wide
    brick.inputs["Mortar Size"].default_value = joint
    brick.inputs["Mortar Smooth"].default_value = 0.0
    brick.inputs["Color1"].default_value = (*(c * (1 - spread) for c in base), 1)
    brick.inputs["Color2"].default_value = (*(c * (1 + spread) for c in base), 1)
    brick.inputs["Mortar"].default_value = (*seam, 1)
    links.new(join.outputs["Vector"], brick.inputs["Vector"])
    links.new(brick.outputs["Color"], bsdf.inputs["Base Color"])
    return m


def build_materials():
    return {
        **grand_seats.materials(),
        # Its pattern is finer than the baked texture: see carpet_pattern.
        "carpet": panels("Carpet", (0.0095, 0.0108, 0.0135), (0.0095, 0.0108, 0.0135), 0.25, 1.0,
                         "XY", joint=0.0, spread=0.12),
        "riser": mc.material("Riser", (0.014, 0.014, 0.015), 0.85),
        "wall": panels("Wall board", (0.075, 0.067, 0.058), (0.012, 0.011, 0.01), 1.25, 3.1, "ZY"),
        "back wall": panels("Back wall board", (0.075, 0.067, 0.058), (0.012, 0.011, 0.01), 1.25,
                            3.1, "ZX"),
        "ceiling": panels("Ceiling board", (0.045, 0.045, 0.048), (0.015, 0.015, 0.016), 3.0, 6.0,
                          "YX", stagger=0.0, joint=0.02, spread=0.08),
        # Painted on: ribs as shapes would shimmer far away.
        "ribs": panels("Ribbed metal", (0.034, 0.034, 0.036), (0.012, 0.012, 0.013), RIB_PITCH, 40.0,
                       "ZY", joint=0.05, spread=0.0),
        "back ribs": panels("Back ribbed metal", (0.034, 0.034, 0.036), (0.012, 0.012, 0.013),
                            RIB_PITCH, 40.0, "ZX", joint=0.05, spread=0.0),
        "black": mc.material("Black", (0.004, 0.004, 0.005), 0.95),
        "screen": mc.material("Screen", (0.004, 0.004, 0.005), 0.95),
        "masking": mc.material("Masking", (0.004, 0.004, 0.005), 0.95),
        "metal": mc.material("Rail", (0.022, 0.022, 0.024), 0.45, 0.5),
        "handrail": mc.material("Handrail", (0.2, 0.2, 0.2), 0.4, 0.6),
        "speaker": mc.material("Speaker", (0.02, 0.02, 0.022), 0.7),
        "grille": mc.material("Vent", (0.07, 0.07, 0.07), 0.6),
        "door": mc.material("Door", (0.03, 0.028, 0.026), 0.5),
        "booth wall": mc.material("Booth paint", (0.2, 0.2, 0.19), 0.8),
        "booth ceiling": mc.material("Booth ceiling", (0.4, 0.4, 0.39), 0.8),
        "booth light": mc.material("Booth light", (0, 0, 0), 0.5, emission=(1.0, 0.9, 0.75),
                                   strength=4.0),
        "projector": mc.material("Projector", (0.03, 0.031, 0.034), 0.5),
        "duct": mc.material("Duct", (0.16, 0.16, 0.165), 0.5),
        # Lit while a film plays, as projectors are.
        "lens": mc.material("Projector lens", (0, 0, 0), 0.5, emission=(0.75, 0.88, 1.0),
                            strength=5.0),
        "nosing": mc.material("Step nosing", (0.11, 0.11, 0.115), 0.6),
        "led": mc.material("Step light", (0, 0, 0), 0.5, emission=(1.0, 0.55, 0.2), strength=2.0),
        "flood": mc.material("Floodlight", (0, 0, 0), 0.5, emission=(1.0, 0.76, 0.48),
                             strength=9.0),
        # By the screen, so they dim with the hall, as the Luxe's do.
        "exit": mc.material("Front exit sign", (0, 0, 0), 0.5, emission=(0.03, 0.9, 0.2),
                            strength=0.5),
        "exit text": mc.material("Front exit text", (0, 0, 0), 0.5, emission=(1, 1, 1),
                                 strength=3.0),
    }


# ----------------------------------------------------------------- the hall


def arc_slab(name, r0, r1, x0, x1, z0, z1, mat, c, step=0.7):
    """The part of the ring from radius r0 to r1 between x0 and x1, from z0 up
    to z1. x0 and x1 may be functions of the radius's y."""
    at = (lambda v, r: v(r) if callable(v) else v)
    n = max(1, math.ceil(abs(at(x1, r0) - at(x0, r0)) / step))
    bm = bmesh.new()
    rings = []
    for r, z in ((r0, z0), (r0, z1), (r1, z1), (r1, z0)):
        a, b = at(x0, r), at(x1, r)
        rings.append([bm.verts.new((x, arc_y(r, x), z))
                      for x in (a + (b - a) * i / n for i in range(n + 1))])
    for i in range(n):
        for a, b in zip(rings, rings[1:] + rings[:1]):
            bm.faces.new((a[i], a[i + 1], b[i + 1], b[i]))
    bm.faces.new([ring[0] for ring in rings])
    bm.faces.new([ring[-1] for ring in rings])
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces[:])
    return mc.to_object(name, bm, [mat], c)


def column_slab(name, xs, front, back, z0, z1, mat, c):
    """A slab from z0 up to z1 between the lines y = front(x) and back(x)."""
    bm = bmesh.new()
    rings = [[bm.verts.new((x, y(x), z)) for x in xs]
             for y, z in ((front, z0), (front, z1), (back, z1), (back, z0))]
    for i in range(len(xs) - 1):
        for a, b in zip(rings, rings[1:] + rings[:1]):
            bm.faces.new((a[i], a[i + 1], b[i + 1], b[i]))
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces[:])
    return mc.to_object(name, bm, [mat], c)


def across(half, n=48):
    return [half * (i / n * 2 - 1) for i in range(n + 1)]


def rail_y(x):
    return min(arc_y(RAIL_R, x), RAIL_Y)


def tube(name, points, radius, mat, c):
    """A round bar through `points`."""
    curve = bpy.data.curves.new(name, "CURVE")
    curve.dimensions = "3D"
    curve.bevel_depth = radius
    curve.bevel_resolution = 2
    spline = curve.splines.new("POLY")
    spline.points.add(len(points) - 1)
    for p, at in zip(spline.points, points):
        p.co = (*at, 1.0)
    curve.materials.append(mat)
    return mc.link(bpy.data.objects.new(name, curve), c)


def build_rows(mats, c):
    for k in range(ROWS):
        r0 = front_r(k)
        r1, z = front_r(k + 1), row_z(k)
        w = half_width(min(k, ROWS - 2))
        if k == ROWS - 1:
            w = WALL_X - 0.02
        arc_slab(f"Row {k + 1} floor", r0, r1, -w, w, PIT, z, mats["carpet"], c)
        below = row_z(k - 1) if k else WALK_Z
        arc_slab(f"Row {k + 1} riser", r0 - 0.02, r0, -w, w, below, z, mats["riser"], c)
    # The walkway in front, and the floor behind the back row, level with it.
    column_slab("Walkway", across(WALL_X - 0.02), lambda x: rail_y(x) + 0.12,
                lambda x: arc_y(LANDING[0] - 0.2, x), PIT, WALK_Z, mats["carpet"], c)
    column_slab("Back platform", across(WALL_X - 0.02), lambda x: arc_y(front_r(ROWS), x),
                lambda x: BACK_Y, PIT, row_z(ROWS - 1), mats["carpet"], c)
    for side in (-1, 1):
        # The landing runs on beside the front steps, to the wall.
        edge = block_edge(FRONT_STEPS) + FLIGHT
        arc_slab("Landing", LANDING_FRONT, LANDING[0], side * edge, side * (WALL_X - 0.01), PIT,
                 LANDING[2], mats["carpet"], c)
        for i, (r0, r1, z) in enumerate(aisle_steps()):
            inner = lambda r, side=side, r0=r0: side * block_edge(r0 + 0.01)
            flight = r0 < LANDING[0]
            outer = lambda r, side=side, r0=r0, flight=flight: side * (
                block_edge(r0 + 0.01) + FLIGHT if flight else WALL_X - 0.01)
            # The edge is a strip of its own, not laid over the step: the
            # player can't tell apart what is a centimetre apart far away.
            arc_slab("Aisle step", r0 + 0.045, r1, inner, outer, PIT, z, mats["carpet"], c)
            arc_slab("Aisle riser", r0, r0 + 0.045, inner, outer, PIT, z - 0.03, mats["riser"], c)
            arc_slab("Nosing", r0, r0 + 0.045, inner, outer, z - 0.03, z, mats["nosing"], c)
            if i % 2 == 0:
                edge = block_edge(r0 + 0.01) + 0.12
                arc_slab("Step light", r0 - 0.03, r0, side * edge, side * (edge + 0.5),
                         z - 0.08, z - 0.05, mats["led"], c)


def railing(mats, c):
    """The rail in front of the front row, over the drop to the screen, and
    those down the outside of the front steps. The bars are thick: the player
    draws one sample a pixel, and thin ones would sparkle."""
    xs = across(WALL_X - 0.1)
    for z, radius in ((1.05, 0.03), (0.72, 0.016), (0.39, 0.016)):
        tube("Front rail", [(x, rail_y(x), WALK_Z + z) for x in xs], radius, mats["metal"], c)
    for x in xs[::4]:
        tube("Rail post", [(x, rail_y(x), WALK_Z), (x, rail_y(x), WALK_Z + 1.05)], 0.025,
             mats["metal"], c)
    low, high, top = LANDING
    for side in (-1, 1):
        x = side * (block_edge(FRONT_STEPS) + FLIGHT)
        rail = [(x, arc_y(FRONT_STEPS, x), WALK_Z + 0.95), (x, arc_y(low, x), top + 0.95),
                (x, arc_y(high, x), top + 0.95)]
        tube("Step rail", rail, 0.03, mats["metal"], c)
        for t in (0.0, 0.5, 1.0):
            at = Vector(rail[0]).lerp(Vector(rail[1]), t)
            tube("Step post", [(at.x, at.y, at.z - 0.95), tuple(at)], 0.022, mats["metal"], c)
        # Round the landing's front, over the drop to the walkway.
        xs = [x + (side * (WALL_X - 0.2) - x) * i / 6 for i in range(7)]
        for up in (0.95, 0.5):
            tube("Landing rail", [(a, arc_y(LANDING_FRONT + 0.08, a), top + up) for a in xs], 0.026,
                 mats["metal"], c)
        for a in xs[::3]:
            y = arc_y(LANDING_FRONT + 0.08, a)
            tube("Landing post", [(a, y, top), (a, y, top + 0.95)], 0.022, mats["metal"], c)


def slope_z(y):
    """The height of the ribbed metal's top along the side walls."""
    top = LANDING[2] + 2.95
    start, end = -10.0, arc_y(front_r(ROWS - 1), WALL_X)
    t = min(max((y - start) / (end - start), 0.0), 1.0)
    return top + (row_z(ROWS - 1) + DADO + 0.4 - top) * t


def floor_z(y):
    """The aisle's height by the wall at depth y."""
    r = math.hypot(CENTRE_Y - y, WALL_X)
    z = WALK_Z
    for r0, _, height in aisle_steps():
        if r >= r0:
            z = height
    return row_z(ROWS - 1) if r >= front_r(ROWS - 1) else z


def build_walls(mats, c):
    for side in (-1, 1):
        # Boards, the front part turned in towards the screen.
        bm = bmesh.new()
        ys = (1.2, 0.0, WALL_KINK, BACK_Y)
        lo = [bm.verts.new((side * wall_x(y), y, PIT)) for y in ys]
        hi = [bm.verts.new((side * wall_x(y), y, CEILING)) for y in ys]
        for i in range(3):
            bm.faces.new((lo[i], lo[i + 1], hi[i + 1], hi[i]))
        mc.to_object("Side wall", bm, [mats["wall"]], c)
        # The ribbed metal along the aisle, open at the door, standing out
        # from the boards by the ledge along its top.
        bm = bmesh.new()
        n = round((-2.2 - BACK_Y) / RIB_PITCH)
        ys = [-2.2 + (BACK_Y + 2.2) * i / n for i in range(n + 1)]
        for y, y1 in zip(ys, ys[1:]):
            door = DOOR_Y - 0.62 < (y + y1) / 2 < DOOR_Y + 0.62
            z0 = LANDING[2] + 2.3 if door else min(floor_z(y), floor_z(y1)) - 0.2
            (a, za), (b, zb) = ((side * wall_x(at), slope_z(at)) for at in (y, y1))
            out = side * LEDGE
            for quad in (((a - out, y, z0), (b - out, y1, z0), (b - out, y1, zb), (a - out, y, za)),
                         ((a - out, y, za), (b - out, y1, zb), (b, y1, zb), (a, y, za))):
                bm.faces.new([bm.verts.new(p) for p in quad])
        bmesh.ops.remove_doubles(bm, verts=bm.verts[:], dist=1e-4)
        mc.to_object("Ribs", bm, [mats["ribs"]], c)
        rail = [(side * (WALL_X - 0.24), y, floor_z(y) + 0.95) for y in (-10.0,)]
        end = arc_y(front_r(ROWS - 1), WALL_X)
        rail.append((side * (WALL_X - 0.24), end, row_z(ROWS - 1) + 0.95))
        tube("Handrail", rail, 0.03, mats["handrail"], c)
        # The door on the landing, under its sign.
        x, z = side * wall_x(DOOR_Y), LANDING[2]
        near, far = sorted((x, x - side * 0.05))
        mc.box("Exit door", (near, DOOR_Y - 0.55, z), (far, DOOR_Y + 0.55, z + 2.2), mats["door"],
               collection=c)
        near, far = sorted((x - side * 0.1, x - side * 0.16))
        mc.box("Exit sign", (near, DOOR_Y - 0.24, z + 2.42), (far, DOOR_Y + 0.24, z + 2.62),
               mats["exit"], collection=c)
        mc.lettering("EXIT", Vector((x - side * 0.165, DOOR_Y, z + 2.52)), Vector((0, -side, 0)),
                     Vector((-side, 0, 0)), 0.16, mats["exit text"], c)
        # Loudspeakers on brackets, between the floodlights.
        for y, z in ((-18.25, 12.4), (-25.75, 14.4)):
            for dy in (-0.55, 0.55):
                x = side * (WALL_X - 0.45)
                box = mc.box("Speaker", (-0.3, -0.35, -0.5), (0.3, 0.35, 0.5), mats["speaker"],
                             0.03, collection=c)
                box.location = (x, y + dy * 1.6, z)
                box.rotation_euler = (0, side * math.radians(-22), 0)
            mc.box("Bracket", (min(side * WALL_X, side * (WALL_X - 0.25)), y - 1.5, z + 0.55),
                   (max(side * WALL_X, side * (WALL_X - 0.25)), y + 1.5, z + 0.63), mats["metal"],
                   collection=c)
    # The back wall: boards, the projection booth, ribbed metal and floods.
    floor = row_z(ROWS - 1)
    booth = floor + DADO + 0.6
    # Open where the booth is, which runs on behind it.
    pierced("Back wall", (-WALL_X, WALL_X), (PIT, CEILING), (BACK_Y - 0.2, BACK_Y),
            [(-BOOTH_X, BOOTH_X, booth, booth + BOOTH_H)], mats["back wall"], c)
    mc.box("Back ribs", (-WALL_X, BACK_Y, floor), (WALL_X, BACK_Y + LEDGE, floor + DADO + 0.4),
           mats["back ribs"], collection=c)
    build_booth(mats, c, booth)


# The projection booth: how wide it is each way, how high, how far it stands out
# from the back wall and how far it runs behind it.
BOOTH_X, BOOTH_H, BOOTH_OUT, BOOTH_IN = 4.2, 3.4, 1.1, 3.2
# Its windows: from and to across, then from and to up from its floor.
WINDOWS = ((-3.55, -2.35, 1.0, 2.3), (-1.75, 1.75, 0.8, 2.5), (2.35, 3.55, 1.0, 2.3))


def pierced(name, xs, zs, ys, holes, mat, c):
    """A wall across the hall between two depths `ys` with rectangular holes,
    side by side: (left, right, bottom, top)."""
    boxes, x = [], xs[0]
    for left, right, bottom, top in sorted(holes):
        boxes += [(x, left, *zs), (left, right, zs[0], bottom), (left, right, top, zs[1])]
        x = right
    boxes.append((x, xs[1], *zs))
    for x0, x1, z0, z1 in boxes:
        if x1 - x0 > 1e-6 and z1 - z0 > 1e-6:
            mc.box(name, (x0, ys[0], z0), (x1, ys[1], z1), mat, collection=c)


def build_booth(mats, c, z):
    """The projection booth over the back row, a room behind open windows with
    two projectors at the middle one, its floor at z."""
    w, front, back, t = BOOTH_X, BACK_Y + BOOTH_OUT, BACK_Y - BOOTH_IN, 0.12
    top = z + BOOTH_H
    windows = [(x0, x1, z + z0, z + z1) for x0, x1, z0, z1 in WINDOWS]
    # The holes end inside the frames: faces in one place would show through
    # each other.
    holes = [(x0 - 0.04, x1 + 0.04, z0 - 0.04, z1 + 0.04) for x0, x1, z0, z1 in windows]
    pierced("Booth", (-w, w), (z, top), (front - t, front), holes, mats["back wall"], c)
    for side in (-1, 1):
        x0, x1 = sorted((side * w, side * (w - t)))
        mc.box("Booth", (x0, BACK_Y, z), (x1, front - t, top), mats["back wall"], collection=c)
    # Down to the top of the ribbed metal.
    mc.box("Booth", (-w, BACK_Y, z - 0.2), (w, front, z), mats["back wall"], collection=c)
    mc.box("Booth", (-w, BACK_Y, top), (w, front, top + 0.1), mats["back wall"], collection=c)
    # Inside.
    lo, hi = -w + t, w - t
    mc.box("Booth inside", (lo, back - 0.1, z), (hi, back, top), mats["booth wall"], collection=c)
    for x0, x1 in ((lo - 0.05, lo), (hi, hi + 0.05)):
        mc.box("Booth inside", (x0, back, z), (x1, front - t, top), mats["booth wall"], collection=c)
    mc.box("Booth inside", (lo, back, top - 0.06), (hi, front - t, top - 0.01),
           mats["booth ceiling"], collection=c)
    for x0, x1, z0, z1 in windows:
        f, out = 0.09, front + 0.07
        for a, b in (((x0 - f, z0 - f), (x1 + f, z0)), ((x0 - f, z1), (x1 + f, z1 + f)),
                     ((x0 - f, z0), (x0, z1)), ((x1, z0), (x1 + f, z1))):
            mc.box("Window frame", (a[0], front - t - 0.02, a[1]), (b[0], out, b[1]), mats["metal"],
                   collection=c)
    for x in (-2.4, 0.0, 2.4):
        mc.box("Booth lamp", (x - 0.65, back + 1.3, top - 0.12), (x + 0.65, back + 1.65, top - 0.06),
               mats["booth light"], collection=c)
        at = Vector((x, back + 1.47, top - 0.16))
        mc.light_area(f"Booth {x}", at, at - Vector((0, 0, 1)), 55.0, 1.2, size_y=0.3)
    lens_z = z + 1.62
    for x in (-0.82, 0.82):
        mc.box("Projector stand", (x - 0.4, front - 2.7, z), (x + 0.4, front - 0.9, z + 0.95),
               mats["projector"], 0.02, collection=c)
        mc.box("Projector", (x - 0.55, front - 2.9, z + 0.95), (x + 0.55, front - 0.75, z + 2.05),
               mats["projector"], 0.06, 3, collection=c)
        for name, radius, y0, y1, mat in (("Projector mount", 0.24, 0.78, 0.6, "metal"),
                                          ("Projector barrel", 0.17, 0.62, 0.3, "projector"),
                                          ("Projector lens", 0.12, 0.31, 0.29, "lens")):
            o = mc.cylinder(name, (0, 0, 0), radius, y0 - y1, mats[mat], 24, c)
            o.rotation_euler = (math.radians(90), 0, 0)
            o.location = (x, front - (y0 + y1) / 2, lens_z)
        mc.cylinder("Projector duct", (x, front - 2.0, (z + 2.05 + top) / 2), 0.17,
                    top - z - 2.05, mats["duct"], 20, c)
    mc.box("Booth duct", (lo, front - 2.2, top - 0.48), (hi, front - 1.85, top - 0.13), mats["duct"],
           0.03, collection=c)
    for x in (-3.4, 3.4):
        mc.box("Booth rack", (x - 0.35, back + 0.02, z), (x + 0.35, back + 0.75, z + 2.1),
               mats["projector"], 0.02, collection=c)


def build_front(mats, c, curve):
    mc.box("Front wall", (-WALL_X, 0.8, PIT), (WALL_X, 1.0, CEILING), mats["black"], collection=c)
    mc.box("Pit", (-WALL_X, -13.0, PIT - 0.2), (WALL_X, 1.0, PIT), mats["black"], collection=c)
    radius = 1 / max(mc.curvature(SCREEN_W / 2, curve), 1e-6) if curve else 0.0

    def curved(name, x0, x1, z0, z1, off, mat):
        bm = bmesh.new()
        uv = bm.loops.layers.uv.new("UVMap")
        n = max(1, round((x1 - x0) / 0.25))
        cols = []
        for i in range(n + 1):
            u = i / n
            x = x0 + (x1 - x0) * u
            p = (x, -off)
            if curve:
                p = (radius * math.sin(x / radius), -radius * (1 - math.cos(x / radius)) - off)
            cols.append((u, bm.verts.new((*p, z0)), bm.verts.new((*p, z1))))
        for (u0, a0, b0), (u1, a1, b1) in zip(cols, cols[1:]):
            face = bm.faces.new((a0, a1, b1, b0))
            for loop, at in zip(face.loops, ((u0, 0), (u1, 0), (u1, 1), (u0, 1))):
                loop[uv].uv = at
        return mc.to_object(name, bm, [mat], c)

    w, low, top, m = SCREEN_W / 2, SCREEN_BOTTOM, SCREEN_BOTTOM + SCREEN_H, MASKING
    screen = curved("Screen", -w, w, low, top, 0.0, mats["screen"])
    curved("Masking", -w - m, w + m, top, top + m, 0.02, mats["masking"])
    curved("Masking", -w - m, w + m, low - m, low, 0.02, mats["masking"])
    curved("Masking", -w - m, -w, low, top, 0.02, mats["masking"])
    curved("Masking", w, w + m, low, top, 0.02, mats["masking"])
    return screen


def build_ceiling(mats, c):
    mc.box("Ceiling", (-WALL_X, BACK_Y, CEILING), (WALL_X, 1.0, CEILING + 0.1), mats["ceiling"],
           collection=c)
    # The vent above the screen.
    for i in range(6):
        y = -3.2 - i * 0.24
        mc.box("Vent slat", (-1.6, y - 0.07, CEILING - 0.12), (1.6, y + 0.07, CEILING - 0.02),
               mats["grille"], collection=c)


# -------------------------------------------------------------------- seats


def seats_of(k):
    """Where row k's seats are, left to right: x, y, z and their turn."""
    n = SEATS[k]
    pitch = WIDE_PITCH if k == ROWS - 1 else SEAT_PITCH
    r = eye_r(k) - EYE_BACK
    # One seat of every row is on the centre line.
    turns = [(i - n // 2) * pitch / r for i in range(n)]
    return [(r * math.sin(a), CENTRE_Y - r * math.cos(a), row_z(k), a) for a in turns]


def build_seats(mats, c, fine):
    """The chair and its right armrest, then the back row's."""
    return [*grand_seats.build(mats, "chair", SEAT_PITCH, c, fine),
            *grand_seats.build(mats, "recliner", WIDE_PITCH, c, fine)]


def place_seats(models, c):
    """`models` as build_seats has them."""
    for k in range(ROWS):
        seat, end = models[2:] if k == ROWS - 1 else models[:2]
        places = seats_of(k)
        named = [(f"Seat {k + 1}.{i}", seat, at) for i, at in enumerate(places)]
        for name, model, at in [*named, (f"End {k + 1}", end, places[-1])]:
            o = mc.link(bpy.data.objects.new(name, model.data), c)
            o.location, o.rotation_euler = at[:3], (0, 0, at[3])


def lamp_face(bm, down, rim):
    """Makes the face of `bm` that points `down` a lamp's glass, the second
    material, inside a rim of the first."""
    bm.normal_update()
    glass = max(bm.faces, key=lambda f: f.normal.dot(down))
    bmesh.ops.inset_region(bm, faces=[glass], thickness=rim)
    glass.material_index = 1


def floodlight(mats, c, at, turn, tilt, power):
    """Two lamps on a bar fixed to a wall at `at`, which faces +y turned by
    `turn` degrees. Their glass faces down, `tilt` degrees out from the wall,
    and their light, from just below it, falls along the wall."""
    place = Matrix.Translation(at) @ Matrix.Rotation(math.radians(turn), 4, "Z")
    parts = [mc.box("Floodlight", (-0.95, 0.0, -0.07), (0.95, 0.07, 0.07), mats["metal"],
                    collection=c)]
    for x in (-0.58, 0.58):
        parts.append(mc.box("Floodlight", (x - 0.05, 0.05, -0.04), (x + 0.05, 0.42, 0.04),
                            mats["metal"], collection=c))
        bm = mc.cube((-0.28, -0.19, -0.13), (0.28, 0.19, 0.13))
        lamp_face(bm, Vector((0, 0, -1)), 0.035)
        head = mc.to_object("Floodlight", bm, [mats["metal"], mats["flood"]], c)
        mc.transform(head, Matrix.Translation((x, 0.44, -0.05))
                     @ Matrix.Rotation(math.radians(tilt), 4, "X"))
        parts.append(head)
        glass = place @ Vector((x, 0.5, -0.26))
        mc.light_area(f"Flood {tuple(at)} {x}", glass, glass + place.to_3x3() @ Vector((0, -0.12, -1)),
                      power, 0.3, spread=150)
    for part in parts:
        mc.transform(part, place)


def downlight(mats, c, x, y):
    """A round lamp let into the ceiling."""
    bm = bmesh.new()
    bmesh.ops.create_cone(bm, cap_ends=True, segments=28, radius1=0.32, radius2=0.32, depth=0.1)
    lamp_face(bm, Vector((0, 0, -1)), 0.06)
    lamp = mc.to_object("Downlight", bm, [mats["metal"], mats["flood"]], c)
    mc.transform(lamp, Matrix.Translation((x, y, CEILING - 0.03)))


def build_lights(mats, c):
    """The house lights: floodlights high on the back and side walls, round
    lamps in the ceiling, and what the hall would bounce."""
    top = row_z(ROWS - 1) + 7.2
    for x in (-13.0, -6.2, 6.2, 13.0):
        floodlight(mats, c, Vector((x, BACK_Y, top)), 0, 50, 130.0)
    for side in (-1, 1):
        for y, z in ((-14.5, 17.0), (-22.0, 18.0), (-29.5, 18.8)):
            floodlight(mats, c, Vector((side * wall_x(y), y, z)), side * 90, 35, 170.0)
    for x in (-9.5, 0.0, 9.5):
        for y in (-10.5, -15.5, -20.5, -25.5, -29.5):
            downlight(mats, c, x, y)
            at = Vector((x, y, CEILING - 0.15))
            mc.light_area(f"Spot {x} {y}", at, Vector((x, y - 1.0, 0)), 230.0, 0.5, shape="DISK",
                          spread=75)
    mc.light_area("Fill", Vector((0, -20, CEILING - 1.4)), Vector((0, -20, 0)), 650.0, 28.0,
                  size_y=22.0)
    # Enough on the ceiling for the texture's 8 bits to show it.
    mc.light_area("Bounce", Vector((0, -18, 12.0)), Vector((0, -18, CEILING)), 160.0, 30.0,
                  size_y=26.0)


# ------------------------------------------------------------------ preview

FIELD = 104


def show(screen, frame, aspect):
    """The picture on the screen, as large as fits, cropped to `aspect`. Only
    the camera sees its light: the player's rooms aren't lit by the film."""
    m = bpy.data.materials.new("Film")
    m.use_nodes = True
    nodes, links, bsdf = mc.nodes_of(m)
    image = nodes.new("ShaderNodeTexImage")
    image.image = bpy.data.images.load(str(frame), check_existing=True)
    image.extension = "CLIP"
    uv = nodes.new("ShaderNodeUVMap")
    uv.uv_map = "UVMap"
    room = SCREEN_W / SCREEN_H
    wide, high = min(1.0, aspect / room), min(1.0, room / aspect)
    own = image.image.size[0] / image.image.size[1]
    crop = min(1.0, aspect / own)
    mapping = nodes.new("ShaderNodeMapping")
    mapping.inputs["Scale"].default_value = (crop / wide, 1 / high, 1)
    mapping.inputs["Location"].default_value = (0.5 - 0.5 * crop / wide, 0.5 - 0.5 / high, 0)
    links.new(uv.outputs["UV"], mapping.inputs["Vector"])
    links.new(mapping.outputs["Vector"], image.inputs["Vector"])
    seen = nodes.new("ShaderNodeLightPath")
    inside = nodes.new("ShaderNodeMath")
    inside.operation = "MULTIPLY"
    links.new(seen.outputs["Is Camera Ray"], inside.inputs[0])
    links.new(image.outputs["Alpha"], inside.inputs[1])
    bsdf.inputs["Base Color"].default_value = (0, 0, 0, 1)
    bsdf.inputs["Specular IOR Level"].default_value = 0
    links.new(image.outputs["Color"], bsdf.inputs["Emission Color"])
    links.new(inside.outputs["Value"], bsdf.inputs["Emission Strength"])
    screen.data.materials[0] = m
    return bsdf


def preview(out, screen, frame, mats, wanted, samples, dimmed):
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    mc.use_gpu(scene)
    scene.cycles.samples = samples
    scene.cycles.use_denoising = True
    scene.cycles.max_bounces = 6
    scene.render.resolution_x, scene.render.resolution_y = 1600, 1200
    scene.view_settings.view_transform = "Standard"
    scene.world = bpy.data.worlds.new("Dark")
    scene.world.color = (0, 0, 0)
    cam = mc.link(bpy.data.objects.new("Eye", bpy.data.cameras.new("Eye")))
    cam.data.lens_unit = "FOV"
    cam.data.clip_start = 0.05
    scene.camera = cam
    energies = {light: light.data.energy for light in mc.LIGHTS}
    flood = mats["flood"].node_tree.nodes["Principled BSDF"].inputs["Emission Strength"]
    bright = flood.default_value
    middle = Vector((0, 0, SCREEN_BOTTOM + SCREEN_H / 2))

    def seat(row):
        k = row - 1
        return Vector((0.0, -(FIRST_EYE + ROW_PITCH * k), row_z(k) + EYE_HEIGHT))

    shots = [(f"row{row}", seat(row), None, FIELD, 16 / 9) for row in (2, 7, 12)]
    shots += [("full", seat(7), None, FIELD, SCREEN_W / SCREEN_H),
              ("side", Vector((15.9, -25.5, floor_z(-25.5) + 1.7)), Vector((-1.5, -4.0, 6.2)), 92, 16 / 9),
              ("back", Vector((-6.0, -11.0, 2.6)), Vector((3.0, -33.0, 9.0)), 88, 16 / 9)]
    for name, at, look, field, aspect in shots:
        for lit in (True, False):
            label = f"{name}-{'paused' if lit else 'playing'}"
            if wanted and label not in wanted and name not in wanted:
                continue
            show(screen, frame, aspect)
            cam.location = at
            cam.data.angle = math.radians(field)
            if look is None:
                # Half way up from level to the screen's middle, as heads tilt.
                up = math.atan2(middle.z - at.z, -at.y)
                print(f"{label}: {-at.y:.1f} m away, screen's middle {math.degrees(up):.0f} degrees up,"
                      f" {math.degrees(2 * math.atan(SCREEN_W / 2 / -at.y)):.0f} degrees wide",
                      flush=True)
                look = at + Vector((0, math.cos(up * 0.6), math.sin(up * 0.6)))
            cam.rotation_euler = (look - at).to_track_quat("-Z", "Y").to_euler()
            share = 1.0 if lit else dimmed
            for light, energy in energies.items():
                light.data.energy = energy * share
            flood.default_value = bright * share
            scene.render.filepath = str(out / f"grand-{label}.png")
            bpy.ops.render.render(write_still=True)
            print("Rendered", scene.render.filepath, flush=True)


def build(curve=SCREEN_CURVE):
    """The whole hall, lit: its materials and the screen."""
    bpy.ops.wm.read_factory_settings(use_empty=True)
    groups = {}
    for name in ("Room", "Seats", "Seat parts"):
        groups[name] = bpy.data.collections.new(name)
        bpy.context.scene.collection.children.link(groups[name])
    room, parts = groups["Room"], groups["Seat parts"]
    mats = build_materials()
    build_rows(mats, room)
    railing(mats, room)
    build_walls(mats, room)
    screen = build_front(mats, room, curve)
    build_ceiling(mats, room)
    build_lights(mats, room)
    models = build_seats(mats, parts, True)
    parts.hide_render = True
    place_seats(models, groups["Seats"])
    print("Seats", sum(SEATS), "of", len(models[0].data.polygons), "faces", flush=True)
    return mats, screen


# ------------------------------------------------------------------- export

# How much finer or coarser than the rest an object's part of the texture is:
# what is far from every seat, or behind you, needs less.
SCALE = {"Ceiling": 0.4, "Back wall": 0.5, "Booth": 0.6, "Booth inside": 0.6, "Front wall": 0.1,
         "Pit": 0.1, "Screen": 0.05, "Masking": 0.05, "Back platform": 0.5, "Vent slat": 0.5}
RISERS = 0.5
# The hall's carpet takes the place of the velvet pattern, which it has none of.
PILE = mc.VELVET
# Up to how far, metres, the copies of a seat are drawn with this share of the
# player's faces.
LEVELS = ((3.2, 1.0), (9.0, 0.27), (1e9, 0.075))
# How much brighter than a real screen's its light on the hall is, for the walls
# beside it to show it.
FILM_GAIN = 2.5
# How much brighter than its own colour the seats' charcoal cloth is in film
# light, which it would swallow, and how far its nap stands up into that light.
# The back row's cloth is light enough as it is.
CLOTH_LIFT, NAP = 4.0, 0.8


def eye(k):
    """The middle seat's eyes in row k."""
    return Vector((0.0, CENTRE_Y - eye_r(k), row_z(k) + EYE_HEIGHT))


def carpet_pattern(size=512, seed=5):
    """The hall's carpet, from -1 to 1 about its colour: a loop pile in yarns of
    a few shades, each a short soft streak."""
    rng = np.random.default_rng(seed)
    f = np.fft.fftfreq(size)
    fx, fy = np.meshgrid(f, f)

    def soft(n, wide, tall):
        """`n` blurred over wide by tall pixels, still tiling."""
        blur = np.exp(-2.0 * np.pi ** 2 * ((fx * wide) ** 2 + (fy * tall) ** 2))
        return np.real(np.fft.ifft2(np.fft.fft2(n) * blur))

    def noise(wide, tall):
        n = soft(rng.standard_normal((size, size)), wide, tall)
        return n / n.std()

    tall = 4
    yarn = np.zeros((size, size))
    for row in range(0, size, tall):
        at = rng.integers(0, size)
        end = at + size
        while at < end:
            long = int(min(rng.integers(6, 46), end - at))
            yarn[row:row + tall, np.arange(at, at + long) % size] = rng.choice(
                (-1.0, -0.4, 0.0, 0.5), p=(0.24, 0.2, 0.36, 0.2))
            at += long
    yarn = soft(yarn, 1.6, 0.7)
    n = 0.42 * yarn + 0.26 * noise(0.8, 0.8) + 0.1 * noise(2.0, 1.2)
    return np.clip(n - n.mean(), -1, 1)


def seen(obj):
    """Leaves out the faces of `obj` that no seat's eyes can see: they'd take
    room in the texture and, a hair behind another, show through it far away.
    The rest are turned to face the eyes: the bake takes the light in front of
    a face."""
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    eyes = [eye(k) for k in range(ROWS)]
    hidden = fl.unseen(bm, eyes)
    bmesh.ops.delete(bm, geom=hidden, context="FACES")
    bm.normal_update()
    away = [f for f in bm.faces
            if all((e - f.calc_center_median()).dot(f.normal) < 0.0 for e in eyes)]
    bmesh.ops.reverse_faces(bm, faces=away)
    print(len(away), "faces turned round", flush=True)
    bm.to_mesh(obj.data)
    bm.free()


def raise_nap(m):
    """Turns the surface of the cloth `m` towards the screen by NAP: its nap
    catches the light along the tops of the seats, which lean back from it."""
    nodes, links, bsdf = mc.nodes_of(m)
    surface = nodes.new("ShaderNodeNewGeometry")
    leant = nodes.new("ShaderNodeVectorMath")
    leant.inputs[1].default_value = (0.0, NAP, 0.0)
    links.new(surface.outputs["Normal"], leant.inputs[0])
    even = nodes.new("ShaderNodeVectorMath")
    even.operation = "NORMALIZE"
    links.new(leant.outputs["Vector"], even.inputs[0])
    links.new(even.outputs["Vector"], bsdf.inputs["Normal"])


def export(out, samples, mats):
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    mc.use_gpu(scene)
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.exposure = 1.3
    scene.world = bpy.data.worlds.new("Dark")
    scene.world.color = (0, 0, 0)
    mc.origin = lambda: eye(START_ROW)
    # Its lamps dim with their light on the walls, which never goes quite out.
    mc.OUT = set()
    mc.GLOW = {"Step light", "Projector lens"}
    mc.DETAIL.update({
        "Seat fabric": (mc.WOVEN, 0.5, 0.16),
        "Wide seat fabric": (mc.WOVEN, 0.35, 0.12),
        "Seat mould": (mc.GRAIN, 0.3, 0.05),
        "Wall board": (mc.WOVEN, 0.12, 0.7),
        "Back wall board": (mc.WOVEN, 0.12, 0.7),
        "Riser": (mc.CARPET, 0.4, 0.3),
        "Carpet": (PILE, 0.85, 0.5),
    })
    work = bpy.data.collections.new("Export")
    scene.collection.children.link(work)

    room = bpy.data.collections["Room"]
    words = [o for o in room.objects if o.name.startswith("Letters ")]
    for o in words:
        room.objects.unlink(o)
        work.objects.link(o)
    lettering = mc.join(words, "Lettering")
    lettering.data.uv_layers.new(name="UV")
    objs = [o for o in room.objects if o.type in ("MESH", "CURVE")]
    mc.select(objs, objs[0])
    bpy.ops.object.convert(target="MESH")
    for o in objs:
        for layer in list(o.data.uv_layers):
            o.data.uv_layers.remove(layer)
        o.data.uv_layers.new(name="UV")
        kind = o.name.split(".")[0]
        scale = RISERS if "riser" in kind else SCALE.get(kind, 1.0)
        o.data.attributes.new("scale", "FLOAT", "FACE").data.foreach_set(
            "value", [scale] * len(o.data.polygons))
    shell = mc.join(objs, "Shell")
    fl.cut_up(shell, fl.spaced(-WALL_X, WALL_X, 1.25), fl.spaced(PIT, CEILING, 1.25),
              fl.closer(1.2, BACK_Y, 0.5, 1.6))
    seen(shell)
    print("Shell", len(shell.data.polygons), "faces", flush=True)
    mc.unwrap([shell], 0.002)
    uv = shell.data.uv_layers.active.data
    for f in shell.data.polygons:
        scale = shell.data.attributes["scale"].data[f.index].value
        for i in f.loop_indices:
            uv[i].uv *= scale
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.uv.select_all(action="SELECT")
    bpy.ops.uv.pack_islands(margin=0.002, rotate=True)
    bpy.ops.object.mode_set(mode="OBJECT")

    # Each seat and its end armrest, from the row it is baked in.
    start, back = START_ROW + 1, ROWS
    sources = [bpy.data.objects[n] for n in (f"Seat {start}.{SEATS[START_ROW] // 2}", f"End {start}",
                                             f"Seat {back}.{SEATS[-1] // 2}", f"End {back}")]
    nearest = build_seats(mats, work, False)
    for o, source in zip(nearest, sources):
        o.location, o.rotation_euler = source.location, source.rotation_euler
    bpy.context.view_layer.update()
    mc.unwrap(nearest, 0.004)
    # The back row's are near only in that row: the chairs get more of the
    # texture.
    for o in nearest[2:]:
        for corner in o.data.uv_layers.active.data:
            corner.uv *= 0.62
    mc.select(nearest, nearest[0])
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.uv.select_all(action="SELECT")
    bpy.ops.uv.pack_islands(margin=0.004, rotate=True)
    bpy.ops.object.mode_set(mode="OBJECT")
    levels = [nearest]
    for far, share in LEVELS[1:]:
        levels.append([mc.decimated(near, f"{near.name} to {far}", share, work) for near in nearest])
    for level in levels:
        for o in level:
            o.hide_render = True

    # The player's seats are within a centimetre of the fine ones.
    reach = (0.012, 0.035)
    mc.baked("Shell", 4096, [(shell, ())], samples, out / "cinema-hall.jpg", 95)
    for o in nearest:
        o.hide_render = False
    mc.baked("Seats", 2048, [(o, [s]) for o, s in zip(nearest, sources)], samples,
             out / "props.jpg", 95, reach)
    for o in nearest:
        o.hide_render = True

    fl.only_film()
    raise_nap(mats["seat"])
    parts = fl.screen_parts(SCREEN_W, SCREEN_H, SCREEN_BOTTOM, -0.05)
    seats, hall = [(o, [s], reach) for o, s in zip(nearest, sources)], [(shell, (), reach)]
    light_seats = fl.film_on(seats, [parts], samples // 2, 1024)
    light = fl.film_on(hall, [[p] for p in parts], samples // 2)
    own_seats = fl.own_colour(seats, 2048, fl.own_path(out / "props.jpg"),
                              [CLOTH_LIFT, CLOTH_LIFT, 1.0, 1.0])
    own = fl.own_colour(hall, 4096, fl.own_path(out / "cinema-hall.jpg"))

    sink = bytearray()
    at = [tuple(mc.origin())]
    lit = fl.on_corners(shell, light, own)
    none = np.zeros((len(lettering.data.loops), fl.BYTES), np.uint8)
    records = [mc.mesh_record(shell, 0, 0, 0.0, 1e9, at, True, film=(lit, sink)),
               mc.mesh_record(lettering, 0, 0, 0.0, 1e9, at, True, film=(none, sink))]
    rows = [seats_of(k) for k in range(ROWS)]
    places = ([p for row in rows[:-1] for p in row], [row[-1] for row in rows[:-1]], rows[-1],
              rows[-1][-1:])
    # The player takes them all to be lit as the starting row's: the back
    # row's are lit from further.
    further = fl.reaching(SCREEN_W, SCREEN_H, SCREEN_BOTTOM, eye(ROWS - 1)) / fl.reaching(
        SCREEN_W, SCREEN_H, SCREEN_BOTTOM, eye(START_ROW))
    near = 0.0
    for (far, _), level in zip(LEVELS, levels):
        for i, (o, where) in enumerate(zip(level, places)):
            lit = fl.on_corners(o, light_seats / (further if i > 1 else 1.0), own_seats)
            records.append(mc.mesh_record(o, 1, 1, near, far, where, False, film=(lit, sink)))
        near = far
    fl.write(out, records, sink, 2)
    mc.detail_texture(out / "detail.png", {PILE: carpet_pattern()})
    params = {
        "screen_width": SCREEN_W,
        "screen_height": SCREEN_H,
        "screen_center": list(mc.to_player(Vector((0.0, 0.0, SCREEN_BOTTOM + SCREEN_H / 2)))),
        "max_curvature": mc.curvature(SCREEN_W / 2 + MASKING, MOST_CURVE),
        "seats": [list(mc.to_player(eye(k))) for k in range(ROWS)],
        "film_gain": FILM_GAIN,
        # Nothing comes nearer your eyes, and the rest of so large a room is
        # told apart better.
        "near": 0.2,
        "side_wall_x": WALL_X,
        "back_wall_z": round(mc.to_player(Vector((0.0, BACK_Y, 0.0)))[2], 3),
        "ceiling_y": round(mc.to_player(Vector((0.0, 0.0, CEILING)))[1], 3),
    }
    (out / "params.json").write_text(json.dumps(params, indent=2) + "\n")
    print("Exported to", out, flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--export", action="store_true",
                        help="bake and write the player's room files into DIR")
    parser.add_argument("--preview", action="store_true")
    parser.add_argument("--frame", type=Path, help="a picture for the screen in previews")
    parser.add_argument("--shots", default="", help="comma-separated preview names")
    parser.add_argument("--samples", type=int,
                        help="path tracing samples: 96 for previews, 512 for baking")
    parser.add_argument("--dimmed", type=float, default=0.042,
                        help="the share of the hall's light that stays while a film plays")
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:])
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if args.export:
        mats, _ = build(curve=0.0)
        export(out, args.samples or 512, mats)
    if args.preview:
        mats, screen = build()
        preview(out, screen, args.frame, mats, [s for s in args.shots.split(",") if s],
                args.samples or 96, args.dimmed)


if __name__ == "__main__":
    main()
