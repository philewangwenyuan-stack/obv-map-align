'use strict';
const el = id => document.getElementById(id);
const form = document.querySelector('form');
const service = el('service');
const error = el('error');
const path = location.pathname.split('/')[2] || '';
let scalar, current;
function loadScalar() {
  if (window.Scalar) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const script = document.createElement('script');
    script.src = '/_docs/scalar.js';
    script.onload = resolve;
    script.onerror = reject;
    document.head.append(script);
  });
}
form.onsubmit = async event => {
  event.preventDefault();
  const scheme = el('scheme').value;
  const jwt = scheme === 'DigitalBearer';
  const secret = el('credential').value.trim().replace(/^Bearer\s+/i, '');
  el('credential').value = '';
  if (!secret) return;
  form.querySelector('button').disabled = true;
  error.textContent = '';
  const headers = jwt ? {Authorization:'Bearer '+secret} : {'X-API-Key':secret};
  async function read(url) {
    const response = await fetch(url, {headers, cache:'no-store',redirect:'error'});
    if (!response.ok) throw new Error(({401:'访问凭证无效或已过期',403:'没有访问权限',404:'该文档不可用',429:'请求频繁，请稍后重试'})[response.status] || '暂时无法获取文档，请检查算法服务');
    return response.json();
  }
  try {
    const all = await read('/openapi.json');
    await loadScalar();
    const names = new Map();
    for (const [route, item] of Object.entries(all.paths)) {
      names.set(route.split('/')[2], Object.values(item)[0].tags[0]);
    }
    service.replaceChildren(new Option('全部算法',''));
    if (names.has('v1')) service.add(new Option(names.get('v1'),'v1'));
    for (const [name,title] of names) {
      if (name !== 'v1') service.add(new Option(title,name));
    }
    async function render(name) {
      if (name && !names.has(name)) throw new Error('未找到此服务或无权查看');
      const content = name ? await read('/api/'+name+'/openapi.json') : all;
      scalar?.destroy();
      el('reference').replaceChildren();
      current = JSON.stringify(content, null, 2);
      service.value = name;
      history.replaceState(null,'',name ? '/docs/'+name : '/docs');
      el('entry').hidden = true;
      el('toolbar').hidden = false;
      scalar = Scalar.createApiReference('#reference', {
        content: structuredClone(content), baseServerURL:location.origin,
        authentication:{preferredSecurityScheme:scheme,securitySchemes:{
          [scheme]:jwt ? {token:secret} : {value:secret}
        }},
        persistAuth:false,telemetry:false,agent:{disabled:true},
        showDeveloperTools:'never',withDefaultFonts:false,hideClientButton:true,
        documentDownloadType:'none',defaultHttpClient:{targetKey:'shell',clientKey:'curl'}
      });
    }
    service.onchange = async () => {
      service.disabled = true;
      try { await render(service.value); }
      catch { location.reload(); }
      finally { service.disabled = false; }
    };
    await render(path);
  } catch (e) {
    el('entry').hidden = false;
    el('toolbar').hidden = true;
    error.textContent = e instanceof TypeError ? '无法载入文档，请检查网络和凭证' : e.message;
  } finally { form.querySelector('button').disabled = false; }
};
el('logout').onclick = () => location.replace('/docs');
el('export').onclick = () => {
  const a = document.createElement('a');
  a.download = (service.value || 'platform')+'-openapi.json';
  a.href = URL.createObjectURL(new Blob([current],{type:'application/json'}));
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
};
window.addEventListener('pageshow', e => { if(e.persisted) location.reload(); });
