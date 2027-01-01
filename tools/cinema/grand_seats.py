"""The Grand's seats, after the hall's own: charcoal fabric chairs with padded
arms that run into moulded cup holders and, in the back row, wide blue-grey
recliners.

Each is built twice: finely, with its seams, gathers and creases, which only
the bake sees, and with few faces for the player, which wears that bake.

A seat faces +y, its cushion's front edge at the origin's y, standing on z = 0.
"""
import math

import bmesh
import bpy
import numpy as np
from mathutils import Matrix, Vector, kdtree, noise
from mathutils.bvhtree import BVHTree

import make_cinema as mc

# How far apart the lines of a fine part are, metres, and of the player's.
FINE, COARSE = 0.0035, 0.05


# ---------------------------------------------------------------- materials


def cloth(name, color, sheen=0.3):
    """Upholstery, a little darker in its seams, where the cloth turns in."""
    m = mc.fabric(name, color, sheen, 0.92)
    nodes, links, bsdf = mc.nodes_of(m)
    seam = nodes.new("ShaderNodeAttribute")
    seam.attribute_name = "seam"
    links.new(mc.ramp(nodes, links, seam.outputs["Fac"], color, tuple(c * 0.55 for c in color)),
              bsdf.inputs["Base Color"])
    return m


def materials():
    return {
        "seat": cloth("Seat fabric", (0.015, 0.0163, 0.0185)),
        "wide": cloth("Wide seat fabric", (0.036, 0.0465, 0.066)),
        "mould": mc.material("Seat mould", (0.005, 0.005, 0.0055), 0.6),
        "lip": mc.material("Cup lip", (0.022, 0.022, 0.023), 0.5),
        "well": mc.material("Cup well", (0.0015, 0.0015, 0.0015), 0.8),
    }


# ----------------------------------------------------------------- padding


def smooth(x, lo, hi):
    """0 below lo, 1 above hi, eased between."""
    t = np.clip((x - lo) / (hi - lo), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def bell(x, width):
    return np.exp(-((x / width) ** 2))


def grid_lines(lo, hi, r, step, at, fine):
    """Where a padded box's faces are cut along one axis: over its rounded
    edges, `at` the seams and no further apart than `step`."""
    edge = np.linspace(0.0, r, 9) if fine else np.array((0.0, 0.42, 1.0)) * r
    stops = sorted({lo + r, hi - r, *(a for a in at if lo + r < a < hi - r)})
    inner = [stops[0]]
    for a, b in zip(stops, stops[1:]):
        n = max(1, math.ceil((b - a) / step))
        inner += [a + (b - a) * i / n for i in range(1, n + 1)]
    return np.array([*(lo + edge[:-1]), *inner, *(hi - edge[:-1][::-1])])


def box_grid(lines):
    """The surface of a box cut along `lines` for each axis: its points and
    its faces, seen from outside."""
    counts = [len(at) for at in lines]
    number, points, faces = {}, [], []

    def point(where):
        if where not in number:
            number[where] = len(points)
            points.append([lines[i][where[i]] for i in range(3)])
        return number[where]

    for axis in range(3):
        b, c = (axis + 1) % 3, (axis + 2) % 3
        for end in (0, counts[axis] - 1):
            for i in range(counts[b] - 1):
                for j in range(counts[c] - 1):
                    quad = []
                    for di, dj in ((0, 0), (1, 0), (1, 1), (0, 1)):
                        where = [0, 0, 0]
                        where[axis], where[b], where[c] = end, i + di, j + dj
                        quad.append(point(tuple(where)))
                    faces.append(quad if end else quad[::-1])
    return np.array(points, float), np.array(faces)


def normals_of(points, faces):
    a, b, c, d = (points[faces[:, i]] for i in range(4))
    flat = np.cross(c - a, d - b)
    out = np.zeros_like(points)
    for i in range(4):
        np.add.at(out, faces[:, i], flat)
    return out / np.maximum(np.linalg.norm(out, axis=1, keepdims=True), 1e-12)


def dense(line, step=0.0025):
    """The points of `line` and those between them."""
    out = []
    for a, b in zip(line, line[1:]):
        a, b = np.array(a, float), np.array(b, float)
        n = max(1, math.ceil(np.linalg.norm(b - a) / step))
        out += [a + (b - a) * i / n for i in range(n)]
    return np.array([*out, np.array(line[-1], float)])


def object_of(name, points, faces, mat, c):
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata([tuple(p) for p in points], [], [tuple(int(i) for i in f) for f in faces])
    mesh.materials.append(mat)
    mesh.polygons.foreach_set("use_smooth", [True] * len(mesh.polygons))
    mesh.update()
    return mc.link(bpy.data.objects.new(name, mesh), c)


def pad(name, lo, hi, r, mat, c, fine, shape=None, seams=(), at=((), (), ()), puff=0.0,
        reach=0.035, groove=0.0022, gather=0.0016, creases=0.0, piped=False, step=None):
    """An upholstered part: a box with edges rounded by `r`, bent by `shape`
    (points to points) and sewn along `seams`, each a line on the box as it was
    before both. Between its seams it is padded out by `puff`; finely built, it
    has the seams' grooves (with a cord in them if `piped`), the gathers along
    them and `creases` this deep."""
    r = min(r, *((b - a) / 2 - 1e-4 for a, b in zip(lo, hi)))
    lines = [grid_lines(lo[i], hi[i], r, step or (FINE if fine else COARSE), at[i], fine)
             for i in range(3)]
    points, faces = box_grid(lines)
    inner = np.array(lo) + r, np.array(hi) - r

    def bent(p):
        core = np.clip(p, *inner)
        away = p - core
        p = core + away * (r / np.maximum(np.linalg.norm(away, axis=1, keepdims=True), 1e-9))
        return shape(p) if shape else p

    points = bent(points)
    out = np.zeros(len(points))
    if seams:
        # How far each point is from the nearest seam, and how far along it.
        d, where = np.full(len(points), np.inf), np.zeros(len(points))
        full = np.ones(len(points))
        for i, line in enumerate(seams):
            sewn = bent(dense(line))
            along = np.cumsum(np.linalg.norm(np.diff(sewn, axis=0, prepend=sewn[:1]), axis=1))
            tree = kdtree.KDTree(len(sewn))
            for k, p in enumerate(sewn):
                tree.insert(p, k)
            tree.balance()
            near = [tree.find(p) for p in points]
            away = np.array([n[2] for n in near])
            # Each seam holds the padding down by itself, so it swells evenly
            # into the corners where two meet.
            full *= 1.0 - bell(away, reach)
            where = np.where(away < d, along[[n[1] for n in near]] + 7.3 * i, where)
            d = np.minimum(d, away)
        out += puff * full
        if fine:
            if piped:
                out += 0.0025 * bell(d, 0.004) - groove * 0.7 * bell(d - 0.009, 0.003)
            else:
                out -= groove * bell(d, 0.0028)
            close = np.nonzero(d < 0.05)[0]
            pulls = [noise.noise((where[i] * 42.0, 3.1, 0.0)) for i in close]
            out[close] += gather * np.array(pulls) * bell(d[close] - 0.008, 0.016)
    if fine and creases:
        soft = [noise.fractal(Vector(p) * 13.0, 0.9, 2.1, 3) for p in points]
        out += creases * np.array(soft)
    points = points + normals_of(points, faces) * out[:, None]
    obj = object_of(name, points, faces, mat, c)
    if fine and seams:
        obj.data.attributes.new("seam", "FLOAT", "POINT").data.foreach_set("value", bell(d, 0.0022))
    return obj


def turned(obj, degrees, at):
    """`obj` leaning back by `degrees`, then moved to `at`."""
    mc.transform(obj, Matrix.Translation(at) @ Matrix.Rotation(math.radians(degrees), 4, "X"))
    return obj


def frame(x, lo, hi, y, inset):
    """A seam on a box's face at depth y, `inset` from its edges, up one side,
    across the top and down the other."""
    x -= inset
    round_ = 0.03
    top = hi - inset
    return [(-x, y, lo), (-x, y, top - round_), (-x + round_ * 0.3, y, top - round_ * 0.3),
            (-x + round_, y, top), (x - round_, y, top), (x - round_ * 0.3, y, top - round_ * 0.3),
            (x, y, top - round_), (x, y, lo)]


# -------------------------------------------------------------- cup holders


def cup_holder(name, centre, half, back, front, corner, top, deep, well, mats, c, fine, coarse=28):
    """A moulded cup holder about `centre` (x, y): a block `half` wide each way
    whose rounded outline runs from `back` behind it to `front` before it, from
    `top` down by `deep`, narrowing to its foot, with an open `well` (its radius
    and depth) under a raised lip. `coarse` is how many sides the player's has."""
    n = 96 if fine else coarse
    radius, depth = well
    turns = np.arange(n) * 2.0 * math.pi / n
    out = np.stack((np.cos(turns), np.sin(turns)), 1)

    def edge(inset):
        """How far the outline is from the cup's middle, each way."""
        lo = np.array((-half + inset + corner, -back + inset + corner))
        hi = np.array((half - inset - corner, front - inset - corner))
        lo, hi = np.minimum(lo, 0.0), np.maximum(hi, 0.0)
        a, b = np.zeros(n), np.full(n, 1.0)
        for _ in range(40):
            m = (a + b) / 2
            p = out * m[:, None]
            inside = np.linalg.norm(p - np.clip(p, lo, hi), axis=1) < corner
            a, b = np.where(inside, m, a), np.where(inside, b, m)
        return a

    # Across, from the middle of the foot outside up over the top and down
    # into the well: distance from the middle, height and material.
    lip = radius + 0.006
    body, rim, hole = 0, 1, 2
    rings = [(edge(0.0) * 0.72, top - deep, body), (edge(0.0) * 0.93, top - deep * 0.55, body),
             (edge(0.0), top - 0.014, body), (edge(0.002), top - 0.005, body),
             (edge(0.008), top, body), (np.full(n, lip + 0.003), top, body),
             (np.full(n, lip), top + 0.003, rim), (np.full(n, radius + 0.002), top + 0.003, rim),
             (np.full(n, radius), top - 0.002, rim), (np.full(n, radius * 0.97), top - depth * 0.5, hole),
             (np.full(n, radius * 0.93), top - depth, hole)]
    points = [np.concatenate(((np.array(centre) + out * away[:, None]), np.full((n, 1), z)), 1)
              for away, z, _ in rings]
    points.append(np.array([[*centre, top - depth], [*centre, top - deep]]))
    faces, parts = [], []
    for k, (_, _, part) in enumerate(rings[1:]):
        for i in range(n):
            j = (i + 1) % n
            faces.append((k * n + i, k * n + j, (k + 1) * n + j, (k + 1) * n + i))
            parts.append(part)
    last = (len(rings) - 1) * n
    middle, foot = len(rings) * n, len(rings) * n + 1
    for i in range(n):
        j = (i + 1) % n
        faces += [(last + i, last + j, middle), (j, i, foot)]
        parts += [hole, body]
    obj = object_of(name, np.concatenate(points), faces, mats["mould"], c)
    obj.data.materials.append(mats["lip"])
    obj.data.materials.append(mats["well"])
    obj.data.polygons.foreach_set("material_index", parts)
    return obj


# ---------------------------------------------------------------- the chair


def chair(mats, pitch, c, fine):
    """The hall's chair: a thick, square-shouldered back wrapped in fabric to
    behind, a boxed cushion over a moulded pan, and its left arm."""
    cloth = mats["seat"]
    w, tall = 0.292, 0.75
    head, side = tall - 0.215, 0.17

    def back(p):
        x, y, z = p.T.copy()
        ahead = smooth(y, -0.09, -0.03)
        y += ahead * (0.016 * bell(z - 0.22, 0.13) + 0.02 * smooth(z, head - 0.01, head + 0.05)
                      + 0.026 * smooth(np.abs(x), 0.13, 0.27) * (1.0 - smooth(z, head - 0.05, tall)))
        shoulder = smooth(z, tall - 0.13, tall)
        z -= 0.022 * shoulder * (x / w) ** 4
        x *= (0.93 + 0.07 * smooth(z, 0.0, 0.32)) * (1.0 - 0.03 * shoulder)
        return np.stack((x, y, z), 1)

    seams = [[(-w, 0.0, head), (w, 0.0, head)],
             [(-side, 0.0, 0.0), (-side, 0.0, head)], [(side, 0.0, 0.0), (side, 0.0, head)]]
    parts = [turned(pad("Back", (-w, -0.135, 0.0), (w, 0.0, tall), 0.042, cloth, c, fine, back,
                        seams, ((-side, side), (), (head - 0.03, head, head + 0.04)),
                        puff=0.014, reach=0.045, gather=0.0008, creases=0.0006), 14, (0, -0.5, 0.36))]

    def shell(p):
        x, y, z = p.T.copy()
        x *= 0.93 + 0.07 * smooth(z, 0.0, 0.32)
        y -= 0.012 * (1.0 - (x / w) ** 2)
        return np.stack((x, y, z), 1)

    parts.append(turned(pad("Shell", (-w + 0.022, -0.158, -0.04), (w - 0.022, -0.115, 0.43), 0.014,
                            mats["mould"], c, fine, shell, step=0.03 if fine else 0.2),
                        14, (0, -0.5, 0.36)))
    half = 0.272

    def cushion(p):
        x, y, z = p.T.copy()
        up = smooth(z, 0.36, 0.44)
        z += up * (0.016 * np.cos(np.pi * x / 0.6) - 0.012 * smooth(-y, 0.25, 0.5))
        # Falls away under the knees.
        z -= 0.03 * smooth(y, -0.13, 0.0) ** 2
        y -= 0.014 * (x / half) ** 2 * smooth(y, -0.2, 0.0)
        return np.stack((x, y, z), 1)

    top = 0.465
    parts.append(pad("Cushion", (-half, -0.55, 0.315), (half, 0.0, top), 0.036, cloth, c, fine,
                     cushion,
                     [[(-side, -0.54, top), (-side, 0.0, top), (-side, 0.0, 0.345)],
                      [(side, -0.54, top), (side, 0.0, top), (side, 0.0, 0.345)],
                      [(-half, 0.0, 0.345), (half, 0.0, 0.345)]],
                     ((-side, side), (), ()), puff=0.015, reach=0.045, gather=0.0008, creases=0.0007))
    parts.append(pad("Pan", (-half + 0.012, -0.5, 0.235), (half - 0.012, -0.02, 0.33), 0.03,
                     mats["mould"], c, fine, step=0.03 if fine else 0.25))
    return mc.join(parts + chair_arm(mats, pitch, -1, c, fine), "Chair")


def chair_arm(mats, pitch, side, c, fine):
    """The arm on a chair's left (-1) or right (1): padded, on a moulded
    standard, its front end a cup holder."""
    x, t = side * pitch / 2, 0.046

    def slope(p):
        p = p.copy()
        p[:, 2] += 0.02 * smooth(p[:, 1], -0.55, -0.05)
        return p

    level = 0.605
    seams = [[(x + s * t, -0.55, level), (x + s * t, -0.05, level)] for s in (-1, 1)]
    top = pad("Arm", (x - t, -0.585, 0.55), (x + t, -0.05, 0.628), 0.026, mats["seat"], c, fine,
              slope, seams, puff=0.004, creases=0.001)
    cup = cup_holder("Cup holder", (x, 0.012), 0.055, 0.09, 0.055, 0.0545, 0.654, 0.088,
                     (0.0415, 0.074), mats, c, fine)
    outline = [(-0.1, 0.0), (-0.085, 0.1), (-0.075, 0.42), (-0.04, 0.565), (-0.56, 0.565),
               (-0.565, 0.4), (-0.5, 0.12), (-0.49, 0.0)]
    stand = mc.profile_slab("Stand", outline[::-1], x - 0.027, x + 0.027, mats["mould"],
                            0.012 if fine else 0.008, c)
    foot = mc.box("Foot", (x - 0.05, -0.53, 0.0), (x + 0.05, -0.06, 0.02), mats["mould"],
                  collection=c)
    return [top, cup, stand, foot]


# ------------------------------------------------------------- the recliner


def recliner(mats, pitch, c, fine):
    """The back row's: a high, round-shouldered back with a head pillow, a deep
    cushion over its footrest, and its broad left arm."""
    cloth = mats["wide"]
    w, tall = 0.41, 0.9
    pillow, half_pillow = tall - 0.3, 0.27

    def back(p):
        x, y, z = p.T.copy()
        ahead = smooth(y, -0.12, -0.04)
        across = np.abs(x) / w
        y += ahead * (0.03 * bell(z - 0.24, 0.15) + 0.05 * smooth(across, 0.62, 0.95)
                      * (1.0 - 0.6 * smooth(z, tall - 0.25, tall))
                      + 0.03 * bell(z - tall + 0.16, 0.13) * (1.0 - smooth(np.abs(x), 0.2, 0.34)))
        shoulder = smooth(z, tall - 0.24, tall)
        z -= 0.075 * shoulder * across ** 3
        x *= (0.95 + 0.05 * smooth(z, 0.0, 0.35)) * (1.0 - 0.09 * shoulder)
        return np.stack((x, y, z), 1)

    # The pillow's lower seam sags, and the wings' run down beside the back.
    sag = [(-half_pillow + 2 * half_pillow * i / 24,
            0.0, pillow - 0.018 * math.sin(math.pi * i / 24)) for i in range(25)]
    seams = [frame(w, 0.0, tall, 0.0, 0.045), sag,
             [(-half_pillow, 0.0, 0.0), (-half_pillow, 0.0, tall - 0.045)],
             [(half_pillow, 0.0, 0.0), (half_pillow, 0.0, tall - 0.045)],
             frame(w, 0.0, tall, -0.18, 0.04)]
    parts = [turned(pad("Back", (-w, -0.18, 0.0), (w, 0.0, tall), 0.065, cloth, c, fine, back, seams,
                        ((-w + 0.045, -half_pillow, 0.0, half_pillow, w - 0.045), (),
                         (pillow - 0.03, pillow, pillow + 0.06)),
                        puff=0.026, reach=0.06, groove=0.003, gather=0.0018, creases=0.001),
                    15, (0, -0.52, 0.34))]
    parts.append(turned(pad("Shell", (-w + 0.03, -0.21, -0.02), (w - 0.03, -0.15, 0.5), 0.02,
                            mats["mould"], c, fine, step=0.03 if fine else 0.25),
                        15, (0, -0.52, 0.34)))
    half = 0.405

    def cushion(p):
        x, y, z = p.T.copy()
        z += smooth(z, 0.36, 0.46) * (0.022 * np.cos(np.pi * x / 0.95) - 0.02 * smooth(-y, 0.3, 0.55))
        z -= 0.035 * smooth(y, -0.14, 0.0) ** 2
        return np.stack((x, y, z), 1)

    top, inset = 0.475, 0.05
    parts.append(pad("Cushion", (-half, -0.6, 0.3), (half, 0.0, top), 0.055, cloth, c, fine, cushion,
                     [[(-half + inset, -0.59, top), (-half + inset, -inset - 0.03, top),
                       (-half + inset + 0.03, -inset, top), (half - inset - 0.03, -inset, top),
                       (half - inset, -inset - 0.03, top), (half - inset, -0.59, top)],
                      [(-half + inset, -0.3, top), (half - inset, -0.3, top)]],
                     ((-half + inset, half - inset), (-0.3, -inset), ()),
                     puff=0.027, reach=0.065, groove=0.003, gather=0.0018, creases=0.001))
    parts.append(pad("Footrest", (-half + 0.01, -0.12, 0.09), (half - 0.01, -0.015, 0.3), 0.035,
                     cloth, c, fine, seams=[[(-half + 0.01, -0.015, 0.2), (half - 0.01, -0.015, 0.2)]],
                     at=((), (), (0.2,)), puff=0.014, creases=0.002))
    parts.append(pad("Base", (-half, -0.6, 0.03), (half, -0.1, 0.3), 0.02, mats["mould"], c, fine,
                     step=0.05 if fine else 0.4))
    return mc.join(parts + recliner_arm(mats, pitch, -1, c, fine), "Recliner")


def recliner_arm(mats, pitch, side, c, fine):
    """The broad arm on a recliner's left (-1) or right (1): sides in the
    seat's cloth, a pad on top and a moulded front with its cup holder."""
    x, t = side * pitch / 2, 0.118
    cloth = mats["wide"]
    body = pad("Arm side", (x - t + 0.012, -0.66, 0.05), (x + t - 0.012, -0.12, 0.57), 0.03, cloth, c,
               fine, seams=[[(x + s * (t - 0.012), -0.6, 0.12), (x + s * (t - 0.012), -0.14, 0.12)]
                            for s in (-1, 1)], puff=0.008, creases=0.002)

    def slope(p):
        p = p.copy()
        p[:, 2] -= 0.025 * smooth(p[:, 1], -0.5, -0.1)
        return p

    level = 0.585
    top = pad("Arm pad", (x - t, -0.68, 0.55), (x + t, -0.13, 0.65), 0.035, cloth, c, fine, slope,
              [[(x + s * t, -0.65, level), (x + s * t, -0.14, level)] for s in (-1, 1)],
              puff=0.012, gather=0.003, creases=0.0025)
    cup = cup_holder("Arm front", (x, -0.045), t + 0.004, 0.1, 0.115, 0.05, 0.63, 0.5,
                     (0.043, 0.08), mats, c, fine, coarse=40)
    return [body, top, cup]


def drop_hidden(obj):
    """Takes out the faces of the player's seat that show from nowhere a viewer
    is: inside other parts, or beneath it."""
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    tree = BVHTree.FromBMesh(bm)
    around = []
    for i in range(96):
        z = 1.0 - (i + 0.5) / 96 * 1.35
        r, a = math.sqrt(max(0.0, 1.0 - z * z)), i * 2.399963
        around.append(Vector((r * math.cos(a), r * math.sin(a), z)))

    def shows(face):
        middle = face.calc_center_median()
        for spot in (middle, *(v.co.lerp(middle, 0.15) for v in face.verts)):
            at = spot + face.normal * 1e-3
            if any(d.dot(face.normal) > 0.02 and tree.ray_cast(at, d)[0] is None for d in around):
                return True
        return False

    bm.normal_update()
    hidden = [f for f in bm.faces if not shows(f)]
    print(obj.name, len(hidden), "of", len(bm.faces), "faces hidden", flush=True)
    bmesh.ops.delete(bm, geom=hidden, context="FACES")
    bm.to_mesh(obj.data)
    bm.free()


def build(mats, kind, pitch, c, fine):
    """A chair or a recliner with its left arm, and the arm that closes a row
    at the right."""
    whole, arm = {"chair": (chair, chair_arm), "recliner": (recliner, recliner_arm)}[kind]
    built = [whole(mats, pitch, c, fine),
             mc.join(arm(mats, pitch, 1, c, fine), f"{kind.capitalize()} end")]
    if not fine:
        for obj in built:
            drop_hidden(obj)
    return built
