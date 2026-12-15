"""Make randomly broken glTF models for comparing nitpick with the Khronos validator.

Usage: python3 -I diffgen.py <out dir> <how many> <seed>
Starts from one valid model and applies one to three random changes per copy. Feed the folder
to kdiff.py.
"""
import json, struct, base64, random, sys, os, copy
out, n, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
random.seed(seed)
os.makedirs(out, exist_ok=True)
f = lambda *v: struct.pack('<%df' % len(v), *v)
chunks = []
def view(b):
    off = sum(len(c) for c in chunks); chunks.append(b + b'\0' * (-len(b) % 4)); return {"buffer": 0, "byteOffset": off, "byteLength": len(b)}
views = [view(f(0,0,0, 1,0,0, 0,1,0)), view(f(0,0,1, 0,0,1, 0,0,1)), view(f(1,0,0,1, 1,0,0,1, 1,0,0,-1)), view(f(0,0, 1,0, 0,1)),
         view(bytes([0,1,0,0, 1,0,0,0, 0,0,0,0])), view(f(0.5,0.5,0,0, 1,0,0,0, 1,0,0,0)), view(struct.pack('<3H', 0, 1, 2)),
         view(f(*([1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1] * 2))), view(f(0, 1)), view(f(0,0,0, 1,0,0)), view(f(0,0,0,1, 0,0,0,1)), view(f(0,0,2, 0,0,2, 0,0,2))]
buf = b''.join(chunks)
acc = lambda v, ct, cnt, ty, **k: dict({"bufferView": v, "componentType": ct, "count": cnt, "type": ty}, **k)
base = {"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, 3]}],
  "nodes": [{"mesh": 0, "skin": 0, "children": [1]}, {"children": [2], "translation": [0, 1, 0]}, {"rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
            {"camera": 0, "matrix": [1,0,0,0, 0,2,0,0, 0,0,1,0, 3,0,0,1]}, {"camera": 1}],
  "cameras": [{"type": "perspective", "perspective": {"yfov": 1, "znear": 0.1, "zfar": 10, "aspectRatio": 1.5}},
              {"type": "orthographic", "orthographic": {"xmag": 1, "ymag": 1, "znear": 0.1, "zfar": 10}}],
  "skins": [{"joints": [1, 2], "skeleton": 1, "inverseBindMatrices": 7}],
  "meshes": [{"weights": [0.5], "primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TANGENT": 2, "TEXCOORD_0": 3, "JOINTS_0": 4, "WEIGHTS_0": 5},
              "indices": 6, "material": 0, "mode": 4, "targets": [{"POSITION": 11}]}]}],
  "materials": [{"alphaMode": "MASK", "alphaCutoff": 0.5, "emissiveFactor": [1, 1, 1],
     "pbrMetallicRoughness": {"baseColorFactor": [1, 1, 1, 1], "metallicFactor": 1, "roughnessFactor": 1, "baseColorTexture": {"index": 0, "texCoord": 0}},
     "normalTexture": {"index": 0, "scale": 1}, "occlusionTexture": {"index": 0, "strength": 1}}],
  "textures": [{"sampler": 0, "source": 0}], "samplers": [{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 33071}],
  "images": [{"uri": "data:image/png;base64," + base64.b64encode(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x04\0\0\0\x02\x08\x06\0\0\0\0\0\0\0\0\0\0\0IDAT\0\0\0\0").decode()}],
  "animations": [{"samplers": [{"input": 8, "output": 9, "interpolation": "LINEAR"}, {"input": 8, "output": 10, "interpolation": "STEP"}],
     "channels": [{"sampler": 0, "target": {"node": 1, "path": "translation"}}, {"sampler": 1, "target": {"node": 2, "path": "rotation"}}]}],
  "buffers": [{"byteLength": len(buf), "uri": "data:application/octet-stream;base64," + base64.b64encode(buf).decode()}],
  "bufferViews": views,
  "accessors": [acc(0, 5126, 3, "VEC3", min=[0,0,0], max=[1,1,0]), acc(1, 5126, 3, "VEC3"), acc(2, 5126, 3, "VEC4"), acc(3, 5126, 3, "VEC2"), acc(4, 5121, 3, "VEC4"),
                acc(5, 5126, 3, "VEC4"), acc(6, 5123, 3, "SCALAR"), acc(7, 5126, 2, "MAT4"), acc(8, 5126, 2, "SCALAR", min=[0], max=[1]), acc(9, 5126, 2, "VEC3"),
                acc(10, 5126, 2, "VEC4"), acc(11, 5126, 3, "VEC3", min=[0,0,2], max=[0,0,2])]}
POOL = [0, 1, 2, 3, 5, 7, 99, -1, 0.5, -0.5, 1.5, 2.0, -1.0, 1e-7, 1e21, 4294967296, "x", "", "POSITION", "rotation", "weights", "CUBICSPLINE", "BLEND", "orthographic",
        True, None, [], {}, [0], [1, 1], [0, 0, 0, 2], [0.5, 0.5, 0.5, 0.5], [0, 0, 0], {"a": 1}, [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1], [1,1,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1],
        [0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,1], [2,0,0,0, 0,-1,0,0, 0,0,3,0, 1,2,3,1], [0,1,0,0, -1,0,0,0, 0,0,1,0, 0,0,0,1]]
KEYS = ["extras", "mode", "targets", "weights", "children", "matrix", "rotation", "scale", "skin", "mesh", "camera", "texCoord", "interpolation", "path", "node", "sampler",
        "TEXCOORD_1", "TEXCOORD_2", "COLOR_0", "JOINTS_1", "WEIGHTS_1", "FOO", "_BAR", "TEXCOORD_01", "NORMAL", "TANGENT", "indices", "material", "alphaCutoff", "zfar", "znear", "xmag", "yfov",
        "normalized", "byteStride", "target", "min", "max", "sparse", "name", "extensions", "orthographic", "perspective"]
SKIP = ("uri", "buffers", "bufferViews")
def containers(node, acc_, path=()):
    if isinstance(node, dict):
        acc_.append(node)
        for k, v in node.items():
            if k not in SKIP: containers(v, acc_, path + (k,))
    elif isinstance(node, list):
        acc_.append(node)
        for v in node: containers(v, acc_, path)
for i in range(n):
    j = copy.deepcopy(base)
    for _ in range(random.randint(1, 3)):
        cs = []; containers(j, cs); c = random.choice(cs)
        r = random.random()
        if isinstance(c, dict):
            if r < 0.5 and c: c[random.choice(list(c))] = copy.deepcopy(random.choice(POOL))
            elif r < 0.8: c[random.choice(KEYS)] = copy.deepcopy(random.choice(POOL))
            elif c: del c[random.choice(list(c))]
        elif c:
            k = random.randrange(len(c))
            if r < 0.6: c[k] = copy.deepcopy(random.choice(POOL))
            elif r < 0.8: c.append(copy.deepcopy(c[k]))
            else: del c[k]
    json.dump(j, open(os.path.join(out, "d%04d.gltf" % i), "w"))
