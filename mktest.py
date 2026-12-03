import re
src = open('/workspace/qwen minecraft.html').read()
# replace loader with local three.min.js + mark boot success even if... just swap URLs list
old = """    'https://cdnjs.cloudflare.com/ajax/libs/three.js/r128/three.min.js',
    'https://unpkg.com/three@0.128.0/build/three.min.js',
    'https://cdn.jsdelivr.net/npm/three@0.128.0/build/three.min.js'"""
assert old in src, "loader block not found"
src = src.replace(old, "'three.min.js'")
open('/workspace/test_local.html','w').write(src)
print("written", len(src))
