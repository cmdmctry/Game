import json
from playwright.sync_api import sync_playwright
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=angle','--use-angle=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    errs=[]
    pg.on('pageerror', lambda e: errs.append(str(e)[:400]))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_function("window.__emberBooted===true", timeout=20000)
    pg.wait_for_function("!document.getElementById('screen-title').classList.contains('hidden')", timeout=90000)
    pg.evaluate("""(() => {const orig=processQueues;window.processQueues=function(b){return orig(Math.max(b,60));};})()""")
    pg.fill('#seed-input', 'audittest')
    pg.click('#btn-enter')
    pg.wait_for_function("G.state==='playing'", timeout=120000)
    pg.wait_for_timeout(30000)
    info = pg.evaluate("""(() => {
      const out={tex:null, mats:{}, meshes:[], sceneKids:R.scene.children.length};
      const t=R.matO.map; out.tex={uuid:t?t.uuid:null, needsUpdate:t?t.needsUpdate:null, hasImg:!!(t&&t.image), w:t&&t.image?t.image.width:0,h:t&&t.image?t.image.height:0};
      for(const k of ['matO','matC','matW']){const m=R[k];out.mats[k]={alphaTest:m.alphaTest,transparent:m.transparent,opacity:m.opacity,visible:m.visible,mapIsSame:(m.map===R.matO.map)};}
      let n=0;
      for(const ch of W.chunks.values())for(const mk in ch.meshes){if(n++>6)break;const mm=ch.meshes[mk];
        out.meshes.push({k:mk,inScene:R.scene.children.indexOf(mm)>=0,vis:mm.visible,pos:[mm.position.x|0,mm.position.z|0],tris:mm.geometry.index?mm.geometry.index.count/3:0});}
      return out;})()""")
    print(json.dumps(info, indent=1))
    # check atlas canvas pixel content (tile 3 = stone at col3,row0)
    at = pg.evaluate("""(() => {const c=ART.atlas,x=c.getContext('2d');const d=x.getImageData(48+8,8,1,1).data;
      const empty=[];for(let i=0;i<28;i++){const px_=x.getImageData((i%8)*16+8,((i/8)|0)*16+8,1,1).data;if(px_[3]===0)empty.push(i);}
      return {sample:[...d], emptyTiles:empty, aw:ART.aw, grid:ART.grid};})()""")
    print('ATLAS:', json.dumps(at))
    print('PAGEERRORS:', errs[:3])
    b.close()
