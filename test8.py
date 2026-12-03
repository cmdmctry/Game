import json
from playwright.sync_api import sync_playwright
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=angle','--use-angle=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    errs=[]; pg.on('pageerror', lambda e: errs.append(str(e)[:300]))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_function("window.__emberBooted===true", timeout=60000)
    pg.wait_for_function("!document.getElementById('screen-title').classList.contains('hidden')", timeout=120000)
    # fast-forward chunk streaming while on title screen
    pg.evaluate("""(() => {const o=processQueues;window.processQueues=function(x){return o(Math.max(x,40));};})()""")
    pg.wait_for_timeout(15000)
    info = pg.evaluate("""(() => {let tris=0,meshes=0;
      R.scene.traverse(o=>{if(o.isMesh&&o.geometry&&o.geometry.index){meshes++;tris+=o.geometry.index.count/3;}});
      return{chunks:W.chunks.size, meshes, tris:Math.round(tris), cam:[R.camera.position.x|0,R.camera.position.y|0,R.camera.position.z|0]};})()""")
    print('TITLE SCENE:', json.dumps(info))
    pg.screenshot(path='shot_title2.png')
    print('ERRS:', errs[:2])
    b.close()
