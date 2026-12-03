from playwright.sync_api import sync_playwright
with sync_playwright() as p:
    b = p.chromium.launch(args=['--use-gl=angle','--use-angle=swiftshader','--enable-unsafe-swiftshader','--no-sandbox'])
    pg = b.new_page(viewport={'width':1280,'height':800})
    pg.on('console', lambda m: print(m.type.upper(),':',m.text[:300]))
    pg.on('pageerror', lambda e: print('PAGEERROR:',str(e)[:500]))
    pg.goto('file:///workspace/test_local.html')
    pg.wait_for_timeout(6000)
    print('booted:', pg.evaluate("window.__emberBooted"))
    print('err visible:', pg.evaluate("!document.getElementById('screen-error').classList.contains('hidden')"))
    print('err msg:', pg.evaluate("document.getElementById('err-msg').textContent"))
    b.close()
