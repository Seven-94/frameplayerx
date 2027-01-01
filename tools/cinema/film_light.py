"""Works out how the film lights a cinema, for the player to add to the room's
baked light in the picture's own colours.

    blender -b --factory-startup --python tools/cinema/film_light.py -- \\
        --room classic --out crates/fp-render/rooms/classic

It adds film light to the Classic or the Luxe that make_cinema.py exported into
DIR, or to the Den that make_den.py did (with --models, as there): it writes
film.bin and cinema.bin, the latter with the walls, floors and ceiling cut into
pieces, as the light is kept at the pieces' corners, and beside each texture a
grey one of how bright the surfaces on it are themselves. The baked textures
stay as they are: what is black on them can still be lit. make_grand.py bakes
its film light with the same functions.

The screen is split into ACROSS x DOWN parts. For each, film.bin holds how much
of its light reaches each corner; for the seats, which share one mesh, how much
of all of theirs. It is matte light only, bounces included.
"""
import argparse
import json
import math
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

# The screen's parts, from the top left, along each row (FILM_ACROSS and
# FILM_DOWN in src/film.rs).
ACROSS, DOWN = 3, 2
PARTS = ACROSS * DOWN
# A corner's bytes: one for each part, or first the whole screen's on a seat,
# each a power of two, STEPS to a doubling, 255 being all of the light of a white
# screen (film_share in cinema.wgsl), 0 none; then the red and the blue of its
# own colour against its brightness, ONE being the same.
BYTES = 8
STEPS, ONE = 24.0, 51.0
TEXELS = 2048
# How much brighter than a real screen's its light on the room is, for the walls
# beside it to show it: as other players' cinemas have it.
GAIN = {"classic": 6.0, "luxe": 6.0, "den": 2.5}


def screen_parts(width, height, bottom, y):
    """The screen's parts as lamps, each as bright as white, at depth `y`
    facing the seats."""
    m = bpy.data.materials.new("Film part")
    m.use_nodes = True
    nodes, links = m.node_tree.nodes, m.node_tree.links
    nodes.clear()
    side = nodes.new("ShaderNodeNewGeometry")
    front = nodes.new("ShaderNodeMath")
    front.operation = "SUBTRACT"
    front.inputs[0].default_value = 1.0
    links.new(side.outputs["Backfacing"], front.inputs[1])
    emit = nodes.new("ShaderNodeEmission")
    links.new(front.outputs["Value"], emit.inputs["Strength"])
    links.new(emit.outputs["Emission"], nodes.new("ShaderNodeOutputMaterial").inputs["Surface"])
    parts = []
    for row in range(DOWN):
        for column in range(ACROSS):
            x0, x1 = (width * ((column + k) / ACROSS - 0.5) for k in (0, 1))
            z1, z0 = (bottom + height * (1.0 - (row + k) / DOWN) for k in (0, 1))
            bm = bmesh.new()
            bm.faces.new([bm.verts.new(p) for p in ((x0, y, z0), (x1, y, z0), (x1, y, z1),
                                                    (x0, y, z1))])
            parts.append(mc.to_object(f"Film part {len(parts)}", bm, [m]))
    return parts


def only_film():
    """Puts out every other light, and leaves the surfaces matte: a shine would
    move with the viewer's head."""
    for obj in bpy.data.objects:
        if obj.type == "LIGHT":
            obj.hide_render = True
    for m in bpy.data.materials:
        b = m.node_tree and m.node_tree.nodes.get("Principled BSDF")
        if not b:
            continue
        for name in ("Emission Strength", "Specular IOR Level", "Metallic", "Coat Weight",
                     "Sheen Weight"):
            for link in list(b.inputs[name].links):
                m.node_tree.links.remove(link)
            b.inputs[name].default_value = 0.0


def cut_up(obj, across, up, along):
    """Cuts `obj`'s large faces where they cross the planes x in `across`,
    z in `up` and y in `along`: the same places for every face, so that no gap
    opens between two that meet."""
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    before = len(bm.faces)
    for axis, planes in ((0, across), (2, up), (1, along)):
        step = min(b - a for a, b in zip(planes, planes[1:]))
        large = [f for f in bm.faces
                 if max(v.co[axis] for v in f.verts) - min(v.co[axis] for v in f.verts) > step]
        geom = list({x for f in large for x in (*f.verts, *f.edges)}) + large
        normal = Vector([float(k == axis) for k in range(3)])
        for at in planes:
            geom = bmesh.ops.bisect_plane(bm, geom=geom, dist=1e-4, plane_co=normal * at,
                                          plane_no=normal)["geom"]
    print(obj.name, before, "faces cut into", len(bm.faces), flush=True)
    bm.to_mesh(obj.data)
    bm.free()


def unseen(bm, eyes):
    """The faces of `bm` that can't be seen from any of `eyes`, leaning and
    standing up included."""
    bm.faces.ensure_lookup_table()
    bm.faces.index_update()
    tree = BVHTree.FromBMesh(bm)
    eyes = [e + Vector(d) for e in eyes
            for d in ((-0.6, 0.0, 0.0), (0.6, 0.0, 0.0), (0.0, 0.5, -0.3), (0.0, -0.1, 0.55))]
    hidden = []
    for f in bm.faces:
        middle = f.calc_center_median()
        corners = [v.co.lerp(middle, 0.08) for v in f.verts]
        spots = [middle, *corners, *(c.lerp(middle, 0.5) for c in corners)]

        def visible(e):
            for s in spots:
                way = s - e
                hit = tree.ray_cast(e, way.normalized(), way.length + 0.01)
                if hit[0] is not None and (hit[2] == f.index or (hit[0] - s).length < 2e-4):
                    return True
            return False

        if not any(visible(e) for e in eyes):
            hidden.append(f)
    print(len(hidden), "of", len(bm.faces), "faces can't be seen", flush=True)
    return hidden


def spaced(lo, hi, step):
    n = max(1, math.ceil((hi - lo) / step))
    return [lo + (hi - lo) * k / n for k in range(n + 1)]


def closer(front, back, near, far):
    """Depths from `front` to `back`, `near` apart by the screen and `far`
    apart further than it."""
    at = [front]
    while at[-1] > back:
        at.append(at[-1] - min(max(0.2 * -at[-1], near), far))
    return at[::-1]


def brightness(sheet):
    return sheet @ np.array((0.2126, 0.7152, 0.0722), np.float32)


def film_on(objs, parts, samples, size=TEXELS, work=None):
    """How much of the light of each group of `parts` reaches `objs`, (object,
    sources) pairs sharing a texture, over that texture from the bottom row up:
    without its grain, given a folder to `work` in."""
    every = [p for group in parts for p in group]
    facing = work and baked_image(objs, "NORMAL", 16, size)
    sheets = []
    for group in parts:
        for p in every:
            p.hide_render = p not in group
        image = baked_image(objs, "LIGHT", samples, size)
        sheet = taken(image, not work)
        if work:
            path = work / "film.exr"
            mc.denoise(image, None, facing, path)
            bpy.data.images.remove(image)
            # What had no light at all is no surface, or inside something else.
            sheet = np.where(sheet > 0.0, taken(bpy.data.images.load(str(path))), 0.0)
            path.unlink()
        sheets.append(brightness(sheet))
    return np.stack(sheets, -1)


def baked_image(objs, kind, samples, size):
    image = bpy.data.images.new(f"Film {kind.lower()}", size, size, alpha=False, float_buffer=True)
    for obj, sources, reach in objs:
        hidden, obj.hide_render = obj.hide_render, False
        mc.bake(obj, image, kind, samples, sources, reach)
        obj.hide_render = hidden
    return image


def taken(image, last=True):
    """The colours of `image`, which is then needed no more if this is the
    `last` time."""
    sheet = mc.pixels(image)
    if last:
        bpy.data.images.remove(image)
    return sheet


def own_colour(objs, size, path, lifts=None):
    """The colour of the surfaces of `objs`, each as many times as bright as
    `lifts` has for it, over their texture. Writes how bright it is, as its
    square root, to `path`."""
    sheet = np.zeros((size, size, 3), np.float32)
    for obj, lift in zip(objs, lifts or [1.0] * len(objs)):
        part = taken(baked_image([obj], "DIFFUSE", 16, size))
        sheet = np.where(part.any(-1, keepdims=True), np.clip(part * lift, 0.0, 1.0), sheet)
    picture = bpy.data.images.new("Own", size, size, alpha=False)
    picture.colorspace_settings.name = "Non-Color"
    rgba = np.ones((size, size, 4), np.float32)
    rgba[..., :3] = np.sqrt(brightness(sheet))[..., None]
    picture.pixels.foreach_set(rgba.ravel())
    picture.filepath_raw = str(path)
    picture.file_format = "JPEG"
    picture.save(quality=90)
    bpy.data.images.remove(picture)
    print("Wrote", path.name, flush=True)
    return sheet


def own_path(texture):
    return texture.with_name(texture.stem + "-own.jpg")


def on_corners(obj, light, own, corner=None, near=2):
    """film.bin's bytes for each corner of `obj`'s faces: what the sheets of
    `light` have there and the colour `own` has, the mean over the faces that
    meet there, being one surface. `corner` numbers the corners that are one, if
    not by where they are and face. The higher `near`, the closer to a corner
    is what counts for it."""
    mesh = obj.data
    mesh.calc_loop_triangles()
    n = len(mesh.loop_triangles)
    loops, verts = np.empty(3 * n, np.int32), np.empty(3 * n, np.int32)
    mesh.loop_triangles.foreach_get("loops", loops)
    mesh.loop_triangles.foreach_get("vertices", verts)
    normal, area, mat = (np.empty(k * n, t) for k, t in ((3, np.float32), (1, np.float32),
                                                         (1, np.int32)))
    mesh.loop_triangles.foreach_get("normal", normal)
    mesh.loop_triangles.foreach_get("area", area)
    mesh.loop_triangles.foreach_get("material_index", mat)
    co = np.empty(3 * len(mesh.vertices), np.float32)
    mesh.vertices.foreach_get("co", co)
    uv = np.empty(2 * len(mesh.loops), np.float32)
    mesh.uv_layers.active.data.foreach_get("uv", uv)
    if corner is None:
        corner = np.concatenate([np.round(co.reshape(-1, 3)[verts] * 500),
                                 np.round(np.repeat(normal.reshape(-1, 3), 3, 0) * 8),
                                 np.repeat(mat, 3)[:, None]], 1).astype(np.int32)
        _, corner = np.unique(corner, axis=0, return_inverse=True)
    corner = corner.reshape(-1, 3)
    uv = uv.reshape(-1, 2)[loops].reshape(-1, 3, 2)
    k = 8
    lit, colour = np.zeros((corner.max() + 1, light.shape[-1])), np.zeros((corner.max() + 1, 3))
    under = np.zeros(corner.max() + 1)
    for a in range(k):
        for b in range(k - a):
            bary = np.array(((a + 1 / 3) / k, (b + 1 / 3) / k, 0.0))
            bary[2] = 1.0 - bary.sum()
            at = np.einsum("k,nkd->nd", bary, uv)

            def there(sheet):
                size = len(sheet)
                x, y = np.clip((at * size).astype(int), 0, size - 1).T
                return sheet[y, x]

            reached, painted = there(light), there(own)
            # What is inside something else would darken the corners round it.
            shows = area * (reached.sum(-1) > 1e-7)
            for c in range(3):
                w = shows * bary[c] ** near
                np.add.at(lit, corner[:, c], reached * w[:, None])
                np.add.at(under, corner[:, c], w)
                np.add.at(colour, corner[:, c], painted * (area * bary[c] ** near)[:, None])
    lit /= np.maximum(under, 1e-12)[:, None]
    hue = colour[:, (0, 2)] / np.maximum(brightness(colour), 1e-12)[:, None]
    corners = np.zeros((len(lit), BYTES), np.uint8)
    steps = np.round(255.0 + STEPS * np.log2(np.maximum(lit, 1e-9)))
    corners[:, :lit.shape[1]] = np.clip(steps, 0, 255)
    corners[:, PARTS:] = np.clip(np.round(hue * ONE), 0, 255)
    out = np.zeros((len(mesh.loops), BYTES), np.uint8)
    out[loops] = corners[corner.ravel()]
    print(f"Film light on {obj.name}: middle {np.median(lit.sum(-1)):.4f}, most "
          f"{lit.sum(-1).max():.3f} of the screen's", flush=True)
    return out


def reaching(width, height, bottom, at):
    """How much light the whole screen gives what is at `at`, as src/film.rs
    takes it for the seats."""
    light = 0.0
    for row in range(DOWN):
        for column in range(ACROSS):
            to = at - Vector((width * ((column + 0.5) / ACROSS - 0.5), 0.0,
                              bottom + height * (1.0 - (row + 0.5) / DOWN)))
            light += max(-to.y, 0.0) / max(to.length, 0.1) ** 3
    return light


def write(out, records, film, detail):
    """Writes the room file and its film light."""
    corners = sum(struct.unpack_from("<I", r, 16)[0] for r in records)
    assert len(film) == corners * BYTES, "every corner has its film light"
    (out / "cinema.bin").write_bytes(
        b"FPXC" + struct.pack("<III", 4, len(records), detail) + b"".join(records))
    (out / "film.bin").write_bytes(film)


def meshes(path):
    """The records of the room file at `path`."""
    data = path.read_bytes()
    at, records = 16, []
    for _ in range(struct.unpack_from("<I", data, 8)[0]):
        size = sum(parts_of(data, at))
        records.append(data[at:at + size])
        at += size
    return records


def parts_of(data, at=0):
    """How many bytes a record's head, vertices, triangles and places take."""
    _, _, _, _, vertices, indices, places = struct.unpack_from("<IIffIII", data, at)
    return 28, 24 * vertices, 4 * indices, 16 * places


def mesh_of(record, name, material, place, collection):
    """The mesh of a `record`, with its vertices in the same order, at `place`."""
    head, vertices, indices, _ = parts_of(record)
    corners = np.frombuffer(record, "<f4", vertices // 4, head).reshape(-1, 6)
    index = np.frombuffer(record, "<u4", indices // 4, head + vertices)
    mesh = bpy.data.meshes.new(name)
    # The player's axes to Blender's.
    mesh.from_pydata([(x, -z, y) for x, y, z in corners[:, :3].tolist()], [],
                     index.reshape(-1, 3).tolist())
    uv = corners[index, 3:5].copy()
    uv[:, 1] = 1.0 - uv[:, 1]
    mesh.uv_layers.new(name="UV").data.foreach_set("uv", uv.ravel())
    mesh.shade_smooth()
    # Baking needs one, though the light is that on the seat it is of.
    mesh.materials.append(material)
    obj = mc.link(bpy.data.objects.new(name, mesh), collection)
    obj.matrix_world = place.copy()
    return obj


def relit(record, film, sink):
    """`record` with each corner's `film` light, its vertices' added to
    `sink`."""
    head, vertices, indices, _ = parts_of(record)
    index = np.frombuffer(record, "<u4", indices // 4, head + vertices)
    corners = np.concatenate([index[:, None], film], 1)
    kept, first, index = np.unique(corners, axis=0, return_index=True, return_inverse=True)
    old = np.frombuffer(record, np.uint8, vertices, head).reshape(-1, 24)
    sink.extend(film[first].tobytes())
    return (record[:16] + struct.pack("<I", len(kept)) + record[20:head]
            + old[kept[:, 0]].tobytes() + index.astype("<u4").tobytes()
            + record[head + vertices + indices:])


def in_the_dark():
    """Readies the scene for baking with no light in it, and gives a collection
    to work in."""
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    mc.use_gpu(scene)
    scene.world = bpy.data.worlds.new("Dark")
    scene.world.color = (0, 0, 0)
    work = bpy.data.collections.new("Export")
    scene.collection.children.link(work)
    return work


def with_gain(out, room):
    """Notes in params.json how strong the film light in `room` is."""
    params = json.loads((out / "params.json").read_text())
    params["film_gain"] = GAIN[room]
    (out / "params.json").write_text(json.dumps(params, indent=2) + "\n")
    print("Added film light to", out, flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--room", choices=(*mc.ROOMS, "den"), required=True)
    parser.add_argument("--seat-model", type=Path)
    parser.add_argument("--models", type=Path, help="the Den's parts (make_den.py)")
    parser.add_argument("--samples", type=int, default=256)
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:])
    if args.room == "den":
        light_den(args.out.resolve(), args.models.resolve(), args.samples)
    else:
        light_cinema(args)
    with_gain(args.out.resolve(), args.room)


def light_cinema(args):
    """The Classic's film light or the Luxe's."""
    out = args.out.resolve()
    _, _, end, _ = mc.build(args.room, args.seat_model and args.seat_model.resolve())
    work = in_the_dark()
    shell, lettering = mc.shell_meshes(work)
    was, *kept = meshes(out / "cinema.bin")
    origin = [tuple(mc.origin())]
    if len(was) != len(mc.mesh_record(shell, 0, 0, 0.0, 1e9, origin, True)) and not (
            out / "film.bin").exists():
        sys.exit(f"{out} isn't this room as make_cinema.py exports it now: export it again")

    only_film()
    # In front of the masking, which stands out from the screen.
    parts = screen_parts(mc.SCREEN_W, mc.SCREEN_H, mc.SCREEN_BOTTOM, -0.07)
    # The seats as they were exported, their light from the ones in the room.
    kind = mc.SEAT_KINDS[mc.SEAT]
    seat = bpy.data.objects[f"Seat {mc.ORIGIN_ROW * mc.SEATS + mc.middle_column()}"]
    models = [seat, seat]
    if end:
        last = next(i for i, (_, end_of_block) in enumerate(mc.seat_columns()) if end_of_block)
        models.append(bpy.data.objects[f"End {mc.ORIGIN_ROW * mc.SEATS + last}"])
    lettering_was, *seats = kept
    drawn = [mesh_of(r, f"Drawn {i}", m.data.materials[0], m.matrix_world, work)
             for i, (r, m) in enumerate(zip(seats, models))]
    for obj in drawn:
        obj.hide_render = True
    bpy.context.view_layer.update()
    # The far seat's corners are on the near one's texture.
    baked_on = [(o, [m], kind["reach"] or (0.03, 0.08))
                for i, (o, m) in enumerate(zip(drawn, models)) if i != 1]
    # The recliner is drawn brighter than its model.
    lift = mc.LEATHER_LIFT if args.room == "luxe" else 1.0
    light_seats = film_on(baked_on, [parts], args.samples, 1024)
    own_seats = own_colour(baked_on, 2048, own_path(out / "props.jpg"),
                           [lift] * len(baked_on))

    hall = [(shell, (), (0.03, 0.08))]
    light = film_on(hall, [[p] for p in parts], args.samples)
    own = own_colour(hall, 4096, own_path(out / "cinema-hall.jpg"))
    cut_up(shell, spaced(-mc.WALL_X, mc.WALL_X, 0.8), spaced(0.0, mc.CEILING, 0.8),
           closer(mc.FRONT_WALL_Y, mc.BACK_Y, 0.35, 1.0))
    sink = bytearray()
    lit = on_corners(shell, light, own)
    # The thin ends of what is behind the walls have the light of what is next
    # to them in the texture, and show through where two walls meet.
    bm = bmesh.new()
    bm.from_mesh(shell.data)
    dark = {f.index for f in unseen(bm, [Vector((0.0, mc.eye_y(k), mc.FLOORS[k] + mc.EYE_HEIGHT))
                                         for k in range(mc.ROWS)])}
    bm.free()
    for f in shell.data.polygons:
        if f.index in dark:
            lit[list(f.loop_indices)] = 0
    records = [mc.mesh_record(shell, 0, 0, 0.0, 1e9, origin, True, film=(lit, sink)),
               relit(lettering_was, np.zeros((parts_of(lettering_was)[2] // 4, BYTES), np.uint8),
                     sink)]
    for obj, record in zip(drawn, seats):
        records.append(relit(record, on_corners(obj, light_seats, own_seats), sink))
    write(out, records, sink, 2)


# How far apart the Den's walls, floors and larger furniture are cut, metres,
# across, up and along; and up for what is narrower than NARROW, as the slats
# behind the screen, which are many.
DEN_STEPS = (0.3, 0.3, 0.3)
NARROW, NARROW_STEP = 0.12, 0.9
# on_corners' `near` there: across its ceiling's long thin faces the mean of
# more would show as rays.
NEAR = 8


def light_den(out, models, samples):
    """The Den's film light, by its screen in the size shown at first: the
    player makes it as much stronger as another is larger. Its meshes are the
    room file's, baked from the same ones built again."""
    import make_den as den
    den.build(models)
    work = in_the_dark()
    furniture = [o for o in bpy.data.collections["Furniture"].objects
                 if o.type == "MESH" and o.data.polygons]
    for obj in furniture:
        den.uv_layers(obj, ("UVMap",))
    # One of each, as every one there is is baked by itself. The city has none
    # of this light.
    built = [mc.join(objs, name) for name, objs in (
        ("Shell", [o for o in bpy.data.collections["Room"].objects
                   if o.type == "MESH" and o.name != "City"]),
        ("Props", [o for o in furniture if not o.get("sofa")]),
        ("Sofa", [o for o in furniture if o.get("sofa")]))]
    for obj in built[1:]:
        obj.data.uv_layers["UVMap"].active_render = True
    only_film()
    parts = screen_parts(den.SCREEN_W, den.SCREEN_H, den.SCREEN_BOTTOM, den.SCREEN_Y - 0.004)
    plain = mc.material("Plain", (0.5, 0.5, 0.5))
    x, y, z = den.EYE
    planes = [spaced(lo, hi, step) for (lo, hi), step in zip((
        (-den.HALF_W - x, den.HALF_W - x), (-z, den.CEILING - z),
        (y - den.FRONT_Y, y - den.BACK_Y)), DEN_STEPS)]
    upright = spaced(-z, den.CEILING - z, NARROW_STEP)
    # The room, the furniture, a panel for each size of the screen, the sofa.
    records = meshes(out / "cinema.bin")
    textures = {0: "cinema-hall.jpg", 1: "props.jpg", len(records) - 1: "near.jpg"}
    sink = bytearray()
    for i, record in enumerate(records):
        if i not in textures:
            film = np.zeros((parts_of(record)[2] // 4, BYTES), np.uint8)
        else:
            record = cut_record(record, planes, upright, 8.0)
            obj = mesh_of(record, f"Drawn {i}", plain, Matrix.Translation(den.EYE), work)
            obj.hide_render = True
            bpy.context.view_layer.update()
            # The room file's meshes lie on the built ones.
            baked_on = [(obj, [built[list(textures).index(i)]], (0.0015, 0.003))]
            light = film_on(baked_on, [[p] for p in parts], samples, work=out)
            own = own_colour(baked_on, 4096, own_path(out / textures[i]))
            head, vertices, indices, _ = parts_of(record)
            film = on_corners(obj, light, own,
                              np.frombuffer(record, "<u4", indices // 4, head + vertices), NEAR)
        records[i] = relit(record, film, sink)
    write(out, records, sink, struct.unpack_from("<I", (out / "cinema.bin").read_bytes(), 12)[0])


def cut_faces(faces, planes):
    """`faces`, each three corners' position and more, cut as cut_record
    says."""
    for axis, places in enumerate(planes):
        step = min(b - a for a, b in zip(places, places[1:]))
        for place in places:
            a, b = faces, np.roll(faces, -1, 1)
            lo, hi = (f(a[..., axis], b[..., axis]) for f in (np.minimum, np.maximum))
            crossed = (lo < place - 1e-4) & (hi > place + 1e-4) & (hi - lo > step)
            hit = crossed.any(1)
            if not hit.any():
                continue
            whole, a, b, crossed = faces[~hit], a[hit], b[hit], crossed[hit]
            # From the same end whichever face it is of, for the same result.
            turned = np.zeros(crossed.shape, bool)
            for k in (2, 1, 0):
                turned = np.where(a[..., k] == b[..., k], turned, a[..., k] > b[..., k])
            start, end = (np.where(turned[..., None], p, q) for p, q in ((b, a), (a, b)))
            run = end[..., axis] - start[..., axis]
            t = (place - start[..., axis]) / np.where(run == 0.0, 1.0, run)
            cut = start + (end - start) * t[..., None]
            cut[..., axis] = place
            # Each turned so that its one cut edge, or its one uncut, is first.
            twice = crossed.sum(1) == 2
            first = np.where(twice, crossed.argmin(1), crossed.argmax(1))
            at = (first[:, None] + np.arange(3)) % 3
            (p, q, s), (m, n, o) = (np.take_along_axis(x, at[..., None], 1).swapaxes(0, 1)
                                    for x in (a, cut))
            once = ~twice
            faces = np.concatenate([whole] + [
                np.stack([c[which] for c in face], 1) for which, face in (
                    (once, (p, m, s)), (once, (m, q, s)),
                    (twice, (p, q, n)), (twice, (p, n, o)), (twice, (o, n, s)))])
    return faces


def cut_record(record, planes, upright, within):
    """`record` with the edges longer than a step cut where they cross
    `planes`, its x, y and z in the player's metres: at the same places in both
    faces an edge is between, so that no gap opens. Narrow faces are cut across
    their height at `upright` instead. Only faces `within` metres of the
    origin."""
    head, vertices, indices, _ = parts_of(record)
    raw = np.frombuffer(record, np.uint8, vertices, head).reshape(-1, 24)
    index = np.frombuffer(record, "<u4", indices // 4, head + vertices)
    corners = np.concatenate([raw[:, :20].copy().view("<f4").astype(float), raw[:, 20:]], 1)
    faces = corners[index].reshape(-1, 3, corners.shape[1])
    before = len(faces)
    far = (np.linalg.norm(faces[..., :3], axis=-1) > within).any(1)
    beyond, faces = faces[far], faces[~far]
    sides = np.roll(faces[..., :3], -1, 1) - faces[..., :3]
    longest = np.linalg.norm(sides, axis=-1).max(1)
    area = np.linalg.norm(np.cross(sides[:, 0], sides[:, 1]), axis=-1)
    narrow = area < NARROW * longest
    faces = np.concatenate([
        cut_faces(faces[~narrow], planes),
        cut_faces(faces[narrow], [planes[0], upright, planes[2]]), beyond])
    print(before, "faces cut into", len(faces), flush=True)
    corners = faces.reshape(-1, corners.shape[1])
    packed = np.concatenate([
        np.ascontiguousarray(corners[:, :5].astype("<f4")).view(np.uint8).reshape(-1, 20),
        np.round(corners[:, 5:]).astype(np.uint8)], 1)
    kept, first, index = np.unique(packed, axis=0, return_index=True, return_inverse=True)
    # In the order they are used, which the player reads faster.
    order = np.argsort(first)
    kept, index = kept[order], np.argsort(order)[index.ravel()]
    return (record[:16] + struct.pack("<II", len(kept), len(index)) + record[24:head]
            + kept.tobytes() + index.astype("<u4").tobytes() + record[head + vertices + indices:])


if __name__ == "__main__":
    main()
