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
    # TEST A: hide all transparent + water meshes -> only opaque blocks render
    pg.evaluate("(() => {for(const ch of W.chunks.values()){if(ch.meshes.c)ch.meshes.c.visible=false;if(ch.meshes.w)ch.meshes.w.visible=false;}})")
    pg.wait_for_timeout(4000)
    px = pg.evaluate("""(() => {const c=document.getElementById('gl');
      const g=c.getContext('webgl2')||c.getContext('webgl');
      const w=c.width,hh=c.height,buf=new Uint8Array(w*hh*4);
      g.readPixels(0,0,w,hh,g.RGBA,g.UNSIGNED_BYTE,buf);
      const cx0=(w*0.3)|0,cx1=(w*0.7)|0,cy0=(hh*0.55)|0,cy1=(hh*0.9)|0;
      const freq={};let n=0;
      for(let y=cy0;y<cy1;y+=3)for(let x=cx0;x<cx1;x+=3){const i=(y*w+x)*4;n++;
        const k=(buf[i]>>4)+','+(buf[i+1]>>4)+','+(buf[i+2]>>4);freq[k]=(freq[k]||0)+1;}
      return{n,distinct:Object.keys(freq).length,top:Object.entries(freq).sort((a,b)=>b[1]-a[1]).slice(0,5)};})()""")
    print('OPAQUE-ONLY PIXELS:', json.dumps(px))
    pg.screenshot(path='shot_opaque.png')
    print('PAGEERRORS:', errs[:3])
    b.close()
