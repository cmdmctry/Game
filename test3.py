import json
from playwright.sync_api import sync_playwright
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=angle','--use-angle=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    errs=[]; logs=[]
    pg.on('pageerror', lambda e: errs.append(str(e)[:400]))
    pg.on('console', lambda m: logs.append(m.type+': '+m.text[:200]))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_function("window.__emberBooted===true", timeout=20000)
    # boot lands on loading screen (initialLoad). Wait for title.
    try: pg.wait_for_function("!document.getElementById('screen-title').classList.contains('hidden')", timeout=90000)
    except Exception as ex: print('title wait fail:', ex)
    print('TITLE:', pg.evaluate("!document.getElementById('screen-title').classList.contains('hidden')"))
    print('STATE after boot:', pg.evaluate("G.state"))
    pg.fill('#seed-input', 'audittest')
    pg.click('#btn-enter')
    try: pg.wait_for_function("G.state==='playing'", timeout=120000)
    except Exception as ex: print('play wait fail:', ex)
    print('STATE:', pg.evaluate("G.state"))
    pg.wait_for_timeout(20000)
    st = pg.evaluate("""(() => {const o={chunks:W.chunks.size,meshes:0};
      for(const ch of W.chunks.values())o.meshes+=Object.keys(ch.meshes).length;return o;})()""")
    print('WORLD:', st)
    px = pg.evaluate("""(() => {const c=document.getElementById('gl');
      const g=c.getContext('webgl2')||c.getContext('webgl');if(!g)return{err:'no ctx'};
      const w=c.width,hh=c.height,buf=new Uint8Array(w*hh*4);
      g.readPixels(0,0,w,hh,g.RGBA,g.UNSIGNED_BYTE,buf);
      const cx0=(w*0.3)|0,cx1=(w*0.7)|0,cy0=(hh*0.55)|0,cy1=(hh*0.9)|0;
      const freq={};let n=0;
      for(let y=cy0;y<cy1;y+=3)for(let x=cx0;x<cx1;x+=3){const i=(y*w+x)*4;n++;
        const k=(buf[i]>>4)+','+(buf[i+1]>>4)+','+(buf[i+2]>>4);freq[k]=(freq[k]||0)+1;}
      return{n,distinct:Object.keys(freq).length,top:Object.entries(freq).sort((a,b)=>b[1]-a[1]).slice(0,6)};})()""")
    print('GROUND PIXELS:', json.dumps(px))
    pg.screenshot(path='shot_world.png')
    fps = pg.evaluate("""new Promise(res=>{let n=0;const t0=performance.now();
      function f(){n++;if(performance.now()-t0<3000)requestAnimationFrame(f);else res(n/((performance.now()-t0)/1000));}
      requestAnimationFrame(f);})""")
    print('FPS(swiftshader):', round(fps,1))
    print('PAGEERRORS:', errs[:5])
    print('LOGTAIL:', logs[-8:])
    b.close()
