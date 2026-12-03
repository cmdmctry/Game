import json, sys
from playwright.sync_api import sync_playwright
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=angle','--use-angle=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    errs=[]
    pg.on('pageerror', lambda e: errs.append(str(e)[:400]))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_function("window.__emberBooted===true", timeout=60000)
    pg.wait_for_function("!document.getElementById('screen-title').classList.contains('hidden')", timeout=120000)
    # TEST A: title screen (camera orbits camp). Sample center-lower pixels for variety.
    def sample():
        return pg.evaluate("""(() => {const c=document.getElementById('gl');
          const g=c.getContext('webgl2')||c.getContext('webgl');
          if(!g)return null;
          const w=c.width,hh=c.height,buf=new Uint8Array(w*hh*4);
          g.readPixels(0,0,w,hh,g.RGBA,g.UNSIGNED_BYTE,buf);
          const cx0=(w*0.3)|0,cx1=(w*0.7)|0,cy0=(hh*0.55)|0,cy1=(hh*0.9)|0;
          const freq={};let n=0;
          for(let y=cy0;y<cy1;y+=3)for(let x=cx0;x<cx1;x+=3){const i=(y*w+x)*4;n++;
            const k=(buf[i]>>4)+','+(buf[i+1]>>4)+','+(buf[i+2]>>4);freq[k]=(freq[k]||0)+1;}
          return{n,distinct:Object.keys(freq).length,top:Object.entries(freq).sort((a,b)=>b[1]-a[1]).slice(0,6)};})()""")
    pg.wait_for_timeout(6000)
    print('TITLE PIXELS:', json.dumps(sample()))
    pg.screenshot(path='shot_title.png')
    # TEST B: enter world
    pg.fill('#seed-input', 'audittest')
    pg.click('#btn-enter')
    pg.wait_for_function("G.state==='playing'", timeout=180000)
    pg.wait_for_timeout(8000)
    print('GAME PIXELS:', json.dumps(sample()))
    info = pg.evaluate("""(() => {
      let opaqueMeshes=0, cutoutMeshes=0, tris=0;
      for(const ch of W.chunks.values()){if(ch.meshes.o){opaqueMeshes++;tris+=ch.meshes.o.geometry.index.count/3;}if(ch.meshes.c)cutoutMeshes++;}
      const cl=R.clouds;
      return{chunks:W.chunks.size, opaqueMeshes, cutoutMeshes, tris:Math.round(tris),
        cloudsCount:cl.count, cloudsVisible:cl.visible,
        camPos:[R.camera.position.x|0,R.camera.position.y|0,R.camera.position.z|0],
        player:[PL.pos.x|0,PL.pos.y|0,PL.pos.z|0], genQ:W.genQ.length, meshQ:W.meshQ.size};})()""")
    print('SCENE:', json.dumps(info))
    pg.screenshot(path='shot_game.png')
    print('PAGEERRORS:', errs[:3])
    b.close()
