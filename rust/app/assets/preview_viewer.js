'use strict';
(() => {
  const body = document.body, image = document.getElementById('preview'), viewport = document.getElementById('viewport');
  const overlayCanvas = document.getElementById('overlay'), overlayContext = overlayCanvas?.getContext('2d');
  const byId = id => document.getElementById(id), allowed = Number(body.dataset.allowed), all = 0xffffff;
  const checks = [...document.querySelectorAll('[data-layer]')], params = new URL(location.href).searchParams;
  const layerKey = 'planetcapture.viewer.layers.v1', viewKey = 'planetcapture.viewer.view.v1';
  let saved = {}; try { saved = JSON.parse(localStorage.getItem(viewKey) || '{}') || {}; } catch (_) {}
  const integer = (value, fallback, lo, hi) => { const n = Number(value); return value !== null && value !== '' && Number.isInteger(n) && n >= lo && n <= hi && n % 25 === 0 ? n : fallback; };
  const resolutions = ['source','640','1280','1920','2560','3840'];
  const storedOrQuery = (key, fallback) => params.has(key) ? params.get(key) : saved[key] ?? fallback;
  const blankTone = () => ({stfEnabled:false,stf:[0,.5,1],enabled:false,channels:Array.from({length:4},()=>[[0,0],[255,255]])});
  const validTone = t => t && typeof t.stfEnabled==='boolean' && typeof t.enabled==='boolean' &&
    Array.isArray(t.stf) && t.stf.length===3 && t.stf.every(Number.isFinite) && t.stf[0]>=0 && t.stf[2]<=1 && t.stf[2]-t.stf[0]>=.001 && t.stf[1]>=.0001 && t.stf[1]<=.9999 &&
    Array.isArray(t.channels) && t.channels.length===4 && t.channels.every(points => Array.isArray(points) && points.length>=2 && points.length<=16 && points[0][0]===0 && points.at(-1)[0]===255 && points.every((p,i)=>Array.isArray(p) && p.length===2 && p.every(v=>Number.isInteger(v)&&v>=0&&v<=255) && (!i || p[0]>points[i-1][0])));
  const decodeTone = value => JSON.parse(atob(value.replace(/-/g,'+').replace(/_/g,'/')));
  const encodeTone = t => btoa(JSON.stringify(t)).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
  let tone=blankTone(); try { const candidate=params.has('tone')?decodeTone(params.get('tone')):saved.tone||decodeTone(body.dataset.tone); if(validTone(candidate))tone=candidate; } catch (_) {}
  const number = (value, fallback, lo, hi) => { const n = Number(value); return value !== null && value !== '' && Number.isFinite(n) ? Math.max(lo, Math.min(hi, n)) : fallback; };
  let selected = Number(body.dataset.selected), reconnect, streamQuery = '';
  let resolution = storedOrQuery('res', body.dataset.resolution); if (!resolutions.includes(resolution)) resolution = 'source';
  let text = integer(storedOrQuery('text', body.dataset.text), 100, 50, 250), stroke = integer(storedOrQuery('stroke', body.dataset.stroke), 100, 50, 300);
  let zoom = number(storedOrQuery('zoom', 1), 1, .05, 32), panX = number(storedOrQuery('panx', 0), 0, -.5, .5), panY = number(storedOrQuery('pany', 0), 0, -.5, .5);
  if (body.dataset.explicit !== '1') {
    try { const value = localStorage.getItem(layerKey); if (value !== null && /^[0-9a-f]{1,6}$/i.test(value)) selected = parseInt(value, 16); } catch (_) {}
  }
  const maxWidth = Number(body.dataset.maxWidth), maxHeight = Number(body.dataset.maxHeight);
  if (maxWidth > 0 && maxHeight > 0) byId('resolution').options[0].textContent = '最高允许（上限 ' + maxWidth + ' × ' + maxHeight + '）';
  const layout = () => {
    const fit = Math.min(viewport.clientWidth / (image.naturalWidth || 1), viewport.clientHeight / (image.naturalHeight || 1));
    return { fit, width: (image.naturalWidth || 1) * fit * zoom, height: (image.naturalHeight || 1) * fit * zoom };
  };
  let overlayData = null;
  const referenceImage = new Image(); let referenceUrl = '';
  const lunarReferenceImage = new Image(); let lunarReferenceUrl = '';
  const layerOn = bit => Boolean((selected >>> bit) & 1);
  const point = value => Array.isArray(value) ? {x:Number(value[0]) || 0,y:Number(value[1]) || 0} : {x:Number(value?.x) || 0,y:Number(value?.y) || 0};
  const screenPoint = value => {
    const p = point(value), source = overlayData?.source || {};
    return {x:p.x / Math.max(1, Number(source.width) || image.naturalWidth || 1) * overlayCanvas.width,
      y:p.y / Math.max(1, Number(source.height) || image.naturalHeight || 1) * overlayCanvas.height};
  };
  const sourceScale = () => overlayCanvas.width / Math.max(1, Number(overlayData?.source?.width) || image.naturalWidth || 1);
  const overlayStroke = factor => Math.max(.75, stroke / 100 * (factor || 1.4));
  const overlayColor = (value, fallback) => Array.isArray(value) ? `rgb(${value[0]},${value[1]},${value[2]})` : (value || fallback);
  const overlayText = (text, x, y, color, align) => {
    const c = overlayContext, size = Math.max(9, 12 * text / 100);
    c.font = `${size}px system-ui,sans-serif`; c.textAlign = align || 'left'; c.textBaseline = 'bottom';
    c.lineWidth = Math.max(2, size / 5); c.strokeStyle = 'rgba(0,0,0,.82)'; c.strokeText(text, x, y);
    c.fillStyle = color || '#bce6ff'; c.fillText(text, x, y);
  };
  const overlayLine = (points, color, width, close) => {
    if (!points || points.length < 2) return;
    const c = overlayContext; c.beginPath();
    points.forEach((value,index) => { const p = screenPoint(value); if (index) c.lineTo(p.x,p.y); else c.moveTo(p.x,p.y); });
    if (close) c.closePath();
    c.strokeStyle = color; c.lineWidth = width; c.stroke();
  };
  const overlayCircle = (x, y, radius, color, width) => {
    overlayContext.beginPath(); overlayContext.arc(x,y,Math.max(.5,radius),0,Math.PI*2);
    overlayContext.strokeStyle = color; overlayContext.lineWidth = width; overlayContext.stroke();
  };
  const drawBodyGrid = body => {
    const center = screenPoint(body.center), radius = Math.max(1, Number(body.radius) * sourceScale());
    const angle = (Number(body.northDegrees) || 0) * Math.PI / 180, mirror = body.mirrorEast ? -1 : 1;
    const project = (longitude,latitude) => {
      const lon = longitude * Math.PI / 180, lat = latitude * Math.PI / 180;
      const x = Math.cos(lat) * Math.sin(lon) * mirror, y = -Math.sin(lat);
      return {x:center.x + (x * Math.cos(angle) - y * Math.sin(angle)) * radius,
        y:center.y + (x * Math.sin(angle) + y * Math.cos(angle)) * radius};
    };
    for (const latitude of [-60,-30,0,30,60]) {
      overlayContext.beginPath();
      for (let longitude=-180;longitude<=180;longitude+=4) {
        const p = project(longitude,latitude);
        if (longitude === -180) overlayContext.moveTo(p.x,p.y); else overlayContext.lineTo(p.x,p.y);
      }
      overlayContext.strokeStyle = 'rgba(105,180,225,.52)'; overlayContext.lineWidth = overlayStroke(.55); overlayContext.stroke();
    }
    for (const longitude of [-150,-120,-90,-60,-30,0,30,60,90,120,150]) {
      overlayContext.beginPath();
      for (let latitude=-88;latitude<=88;latitude+=4) {
        const p = project(longitude,latitude);
        if (latitude === -88) overlayContext.moveTo(p.x,p.y); else overlayContext.lineTo(p.x,p.y);
      }
      overlayContext.strokeStyle = 'rgba(105,180,225,.42)'; overlayContext.lineWidth = overlayStroke(.5); overlayContext.stroke();
    }
  };
  const drawRawMarker = (marker, defaultColor, labelIndex) => {
    const p = screenPoint(marker), color = overlayColor(marker.color, defaultColor);
    overlayCircle(p.x,p.y,overlayStroke(3.2),color,overlayStroke(.9));
    overlayContext.fillStyle = color; overlayContext.beginPath(); overlayContext.arc(p.x,p.y,overlayStroke(1.5),0,Math.PI*2); overlayContext.fill();
    if (marker.name || marker.label) overlayText(marker.name || marker.label,p.x+overlayStroke(5),p.y-overlayStroke(4),color);
    return {p,color};
  };
  const drawOverlay = () => {
    if (!overlayContext || !overlayData) return;
    const c = overlayContext, data = overlayData, body = data.body, analysis = data.analysis || {};
    c.clearRect(0,0,overlayCanvas.width,overlayCanvas.height); c.save();
    const center = {x:overlayCanvas.width/2,y:overlayCanvas.height/2};
    if (layerOn(0)) {
      const lines = data.frame?.lines || [];
      if (lines.length) {
        const width = Math.min(overlayCanvas.width*.72,Math.max(190,280*text/100));
        const height = 18 + lines.length * Math.max(16,18*text/100);
        c.fillStyle='rgba(3,10,16,.78)'; c.fillRect(10,10,width,height);
        c.strokeStyle='rgba(75,135,180,.9)'; c.lineWidth=overlayStroke(.7); c.strokeRect(10,10,width,height);
        lines.forEach((line,index)=>overlayText(String(line),18,10+(index+1)*Math.max(16,18*text/100),index?'#c8dae8':'#8fd3ff'));
      }
    }
    if (layerOn(1)) {
      overlayLine([[center.x-overlayCanvas.width/25,center.y],[center.x+overlayCanvas.width/25,center.y]],'rgba(145,215,255,.85)',overlayStroke(.8));
      overlayLine([[center.x,center.y-overlayCanvas.height/25],[center.x,center.y+overlayCanvas.height/25]],'rgba(145,215,255,.85)',overlayStroke(.8));
      for (const fraction of [.25,.5,.75]) overlayCircle(center.x,center.y,Math.min(overlayCanvas.width,overlayCanvas.height)*fraction*.75,'rgba(120,180,220,.28)',overlayStroke(.55));
    }
    if (body?.detected) {
      const bodyCenter = screenPoint(body.center), radius = Number(body.radius)*sourceScale();
      if (layerOn(2)) overlayCircle(bodyCenter.x,bodyCenter.y,radius,'rgba(255,216,105,.9)',overlayStroke(.9));
      if (layerOn(3) && body.showGrid !== false) drawBodyGrid(body);
      if (layerOn(4) && body.showAxis !== false) {
        const angle=(Number(body.northDegrees)||0)*Math.PI/180, start={x:bodyCenter.x+Math.sin(angle)*radius*1.08,y:bodyCenter.y-Math.cos(angle)*radius*1.08};
        const end={x:bodyCenter.x-Math.sin(angle)*radius*1.08,y:bodyCenter.y+Math.cos(angle)*radius*1.08};
        overlayLine([start,end],'rgba(115,238,180,.9)',overlayStroke(.85)); overlayText('N',end.x,end.y-4,'#73eeb4','center');
      }
      if (layerOn(6)) (body.features||[]).forEach(marker=>drawRawMarker(marker,'#ffd66e'));
      if (layerOn(7)) {
        const phase=body.phase;
        if (phase && Number(phase.illumination)<.999) {
          const illumination=Math.max(0,Math.min(1,Number(phase.illumination))), angle=(Number(phase.brightLimb)||0)*Math.PI/180;
          const x=bodyCenter.x+Math.sin(angle)*radius, y=bodyCenter.y-Math.cos(angle)*radius;
          const half=Math.abs(Math.cos(Math.PI*illumination))*radius;
          overlayLine([[x-Math.cos(angle)*half,y-Math.sin(angle)*half],[x+Math.cos(angle)*half,y+Math.sin(angle)*half]],'rgba(245,228,170,.9)',overlayStroke(.8));
        }
        const planet=body.planet||{};
        if (planet.jupiterBands) for (const fraction of [-.62,-.38,-.12,.16,.42,.68]) {
          const half=Math.sqrt(Math.max(0,radius*radius-(fraction*radius)**2));
          overlayLine([[bodyCenter.x-half,bodyCenter.y+fraction*radius],[bodyCenter.x+half,bodyCenter.y+fraction*radius]],'rgba(235,184,120,.72)',overlayStroke(.6));
        }
        if (planet.jupiterRedSpot) overlayCircle(bodyCenter.x+radius*.28,bodyCenter.y+radius*.16,radius*.11,'rgba(238,105,75,.95)',overlayStroke(.9));
        if (planet.saturnRings) {
          c.beginPath(); c.ellipse(bodyCenter.x,bodyCenter.y,radius*1.7,radius*.42,0,0,Math.PI*2); c.strokeStyle='rgba(230,205,145,.8)'; c.lineWidth=overlayStroke(.9); c.stroke();
        }
        if (planet.innerPhase) { c.beginPath(); c.ellipse(bodyCenter.x,bodyCenter.y,radius*.42,radius,0,0,Math.PI*2); c.strokeStyle='rgba(215,230,250,.72)'; c.lineWidth=overlayStroke(.55); c.stroke(); }
        if (planet.marsFeatures) overlayLine([[bodyCenter.x-radius*.4,bodyCenter.y-radius*.1],[bodyCenter.x+radius*.5,bodyCenter.y+radius*.23]],'rgba(205,110,75,.78)',overlayStroke(.8));
      }
    }
    if (layerOn(8)) (data.catalog||[]).forEach(marker=>drawRawMarker({...marker,color:marker.selected?[255,220,90]:[115,195,255]},'#73c3ff'));
    if (layerOn(9)) (data.deepSky||[]).forEach(marker=>drawRawMarker({...marker,color:[175,135,255]},'#af87ff'));
    if (layerOn(10)) (data.satellites||[]).forEach(marker=>drawRawMarker({...marker,color:[110,235,225]},'#6eebe1'));
    if (layerOn(11)) (body?.solarFeatures||[]).filter(marker=>!marker.flare).forEach(marker=>drawRawMarker({...marker,color:[255,215,100]},'#ffd764'));
    if (layerOn(12)) (body?.solarFeatures||[]).filter(marker=>marker.flare).forEach(marker=>drawRawMarker({...marker,color:[255,120,85]},'#ff7855'));
    if (layerOn(13) && body?.brightest) {
      const marker=drawRawMarker({...body.brightest,color:[255,245,155]},'#fff59b');
      if (body.goes) overlayText(body.goes,marker.p.x+8,marker.p.y+20,'#fff59b');
    }
    if (layerOn(14)) (body?.prominences||[]).forEach(marker=>drawRawMarker({...marker,color:[255,172,105]},'#ffac69'));
    if (layerOn(15)) (body?.prominenceEruptions||[]).forEach(marker=>drawRawMarker({...marker,color:[255,96,72]},'#ff6048'));
    if (layerOn(16) && data.guiding) {
      const guide=data.guiding;
      if (guide.searchBox) overlayLine(guide.searchBox,'rgba(100,230,255,.9)',overlayStroke(.7),true);
      (guide.features||[]).forEach(marker=>drawRawMarker({...marker,color:[115,235,255]},'#73ebff'));
      if (guide.centroid) drawRawMarker({...guide.centroid,color:[255,220,80]},'#ffdc50');
    }
    if (layerOn(17) && data.tuning) {
      if (data.tuning.center) drawRawMarker({...data.tuning.center,color:[255,170,215]},'#ffaad7');
      if (data.tuning.brightness) drawRawMarker({...data.tuning.brightness,color:[120,220,255]},'#78dcff');
    }
    if (layerOn(18)) (analysis.markers||[]).forEach(marker=>drawRawMarker(marker,'#ffcf61'));
    if (layerOn(19)) {
      (data.measurements||[]).forEach(item=>{
        if (item.line) overlayLine(item.line,overlayColor(item.color,'#ffd56c'),overlayStroke(.8));
        if (item.rect) { const a=screenPoint([item.rect[0],item.rect[1]]),b=screenPoint([item.rect[2],item.rect[3]]); overlayLine([a,{x:b.x,y:a.y},b,{x:a.x,y:b.y}],overlayColor(item.color,'#ffd56c'),overlayStroke(.7),true); }
        if (item.name) { const p=screenPoint(item.position||item.line?.[0]||[0,0]); overlayText(item.name,p.x,p.y,'#ffd56c'); }
      });
    }
    if (layerOn(20) && data.reference) {
      (data.reference.outlines||[]).forEach(line=>overlayLine(line,'rgba(175,185,255,.75)',overlayStroke(.65)));
      (data.reference.markers||[]).forEach(marker=>drawRawMarker({...marker,color:[180,185,255]},'#b4b9ff'));
    }
    if (layerOn(20)) {
      for (const [reference,metadata,color] of [[referenceImage,data.referenceImage,'rgba(175,190,255,.85)'],[lunarReferenceImage,data.lunarReferenceImage,'rgba(185,175,255,.9)']]) {
        if (!metadata || !reference.complete || !reference.naturalWidth) continue;
        const refCenter=screenPoint([metadata.x,metadata.y]), refRadius=Math.max(1,Number(metadata.radius)*sourceScale());
        c.globalAlpha=Math.max(.05,Math.min(1,Number(metadata.opacity)||38)/100); c.drawImage(reference,refCenter.x-refRadius*1.025,refCenter.y-refRadius*1.025,refRadius*2.05,refRadius*2.05); c.globalAlpha=1;
        c.strokeStyle=color;c.lineWidth=overlayStroke(.7);c.strokeRect(refCenter.x-refRadius*1.025,refCenter.y-refRadius*1.025,refRadius*2.05,refRadius*2.05);
      }
    }
    if (layerOn(21)) (data.offscreenTargets||[]).forEach(marker=>drawRawMarker({...marker,color:[255,170,70]},'#ffaa46'));
    if (layerOn(22)) (data.fields||[]).forEach(field=>overlayLine(field.polygon,overlayColor(field.color,'#76d4ff'),overlayStroke(.75),true));
    if (layerOn(23)) {
      (data.matchLines||[]).forEach(line=>overlayLine(line,'rgba(255,115,210,.9)',overlayStroke(.8)));
      (data.matchPoints||[]).forEach(marker=>drawRawMarker({...marker,color:marker.reference?[185,140,255]:[100,255,180]},'#b9eaff'));
    }
    if (layerOn(5) && data.scale) {
      const length=Math.min(overlayCanvas.width*.28,220), x=overlayCanvas.width*.08, y=overlayCanvas.height-Math.max(28,overlayCanvas.height*.08);
      overlayLine([[x,y],[x+length,y]],'rgba(145,215,255,.9)',overlayStroke(1)); overlayLine([[x,y-7],[x,y+7]],'rgba(145,215,255,.9)',overlayStroke(.8)); overlayLine([[x+length,y-7],[x+length,y+7]],'rgba(145,215,255,.9)',overlayStroke(.8));
      overlayText(data.scale.label||'比例尺',x+length/2,y-10,'#91d7ff','center');
    }
    c.restore();
  };
  const render = () => {
    if (!image.naturalWidth || !viewport.clientWidth || !viewport.clientHeight) return;
    const box = layout(), maxX = Math.max(0, (box.width - viewport.clientWidth) / 2), maxY = Math.max(0, (box.height - viewport.clientHeight) / 2);
    panX = Math.max(-maxX, Math.min(maxX, panX * box.width)) / box.width;
    panY = Math.max(-maxY, Math.min(maxY, panY * box.height)) / box.height;
    image.style.width = box.width + 'px'; image.style.height = box.height + 'px';
    image.style.left = (viewport.clientWidth - box.width) / 2 + panX * box.width + 'px';
    image.style.top = (viewport.clientHeight - box.height) / 2 + panY * box.height + 'px';
    if (overlayCanvas) {
      overlayCanvas.width = Math.max(1, Math.round(box.width));
      overlayCanvas.height = Math.max(1, Math.round(box.height));
      overlayCanvas.style.width = box.width + 'px'; overlayCanvas.style.height = box.height + 'px';
      overlayCanvas.style.left = image.style.left; overlayCanvas.style.top = image.style.top;
      drawOverlay();
    }
    byId('zoomValue').textContent = Math.round(zoom * 100) + '%';
    byId('streamStatus').textContent = '当前接收：' + image.naturalWidth + ' × ' + image.naturalHeight;
  };
  const viewQuery = () => '&zoom=' + zoom.toFixed(4) + '&panx=' + panX.toFixed(5) + '&pany=' + panY.toFixed(5);
  const remember = () => {
    try { localStorage.setItem(layerKey, selected.toString(16)); localStorage.setItem(viewKey, JSON.stringify({res:resolution,text,stroke,zoom,panx:panX,pany:panY,tone})); } catch (_) {}
    const query = 'layers=' + selected.toString(16) + '&res=' + resolution + '&text=' + text + '&stroke=' + stroke + '&tone=' + encodeTone(tone);
    byId('embedLink').href = '/?embed=1&' + query + viewQuery();
    const url = new URL(location.href);
    for (const [key, value] of new URLSearchParams(query + viewQuery())) url.searchParams.set(key, value);
    try { history.replaceState(null, '', url); } catch (_) {}
  };
  const update = save => {
    selected = (selected & all) >>> 0;
    for (const check of checks) check.checked = Boolean(selected & allowed & Number(check.dataset.layer));
    byId('resolution').value = resolution; byId('textScale').value = text; byId('strokeScale').value = stroke;
    byId('textValue').textContent = text + '%'; byId('strokeValue').textContent = stroke + '%';
    const query = 'layers=' + selected.toString(16) + '&res=' + resolution + '&text=' + text + '&stroke=' + stroke + '&tone=' + encodeTone(tone);
    if (query !== streamQuery) { streamQuery = query; clearTimeout(reconnect); image.src = '/stream.mjpg?' + query; }
    byId('embedLink').href = '/?embed=1&' + query + viewQuery();
    render(); if (save) remember();
  };
  const setZoom = (value, x = viewport.clientWidth / 2, y = viewport.clientHeight / 2) => {
    const old = layout(), next = Math.max(.05, Math.min(32, value)), ratio = next / zoom;
    panX = (x - viewport.clientWidth / 2 - (x - viewport.clientWidth / 2 - panX * old.width) * ratio) / (old.width * ratio);
    panY = (y - viewport.clientHeight / 2 - (y - viewport.clientHeight / 2 - panY * old.height) * ratio) / (old.height * ratio);
    zoom = next; render(); remember();
  };
  const curveCanvas=byId('webCurveCanvas'), curveContext=curveCanvas.getContext('2d');
  let curveChannel=0, curveSelected=0, curveDragging=false, toneTimer;
  const curveValue=(points,x)=>{
    const n=points.length,d=[],m=[];
    for(let i=0;i<n-1;i++)d[i]=(points[i+1][1]-points[i][1])/(points[i+1][0]-points[i][0]);
    m[0]=d[0];m[n-1]=d[n-2];
    for(let i=1;i<n-1;i++){const a=points[i][0]-points[i-1][0],b=points[i+1][0]-points[i][0];m[i]=d[i-1]*d[i]<=0?0:3*(a+b)/((a+2*b)/d[i-1]+(2*a+b)/d[i]);}
    let i=0;while(i<n-2&&x>points[i+1][0])i++;const h=points[i+1][0]-points[i][0],t=Math.max(0,Math.min(1,(x-points[i][0])/h));
    return Math.max(0,Math.min(255,(2*t*t*t-3*t*t+1)*points[i][1]+(t*t*t-2*t*t+t)*h*m[i]+(-2*t*t*t+3*t*t)*points[i+1][1]+(t*t*t-t*t)*h*m[i+1]));
  };
  const drawTone=()=>{
    byId('webStfEnabled').checked=tone.stfEnabled;byId('webCurvesEnabled').checked=tone.enabled;
    for(const [i,id] of ['webStfShadows','webStfMidtones','webStfHighlights'].entries())byId(id).value=Number(tone.stf[i].toFixed(4));
    const points=tone.channels[curveChannel],point=points[curveSelected]||points[0];
    byId('webCurveInput').value=point[0];byId('webCurveOutput').value=point[1];byId('webCurveInput').disabled=curveSelected===0||curveSelected===points.length-1;
    byId('webCurveDelete').disabled=curveSelected===0||curveSelected===points.length-1;
    const c=curveContext,w=curveCanvas.width,h=curveCanvas.height,left=28,top=18,pw=w-46,ph=h-48;
    c.fillStyle='#09131c';c.fillRect(0,0,w,h);c.strokeStyle='#294052';c.lineWidth=1;
    for(let i=0;i<=4;i++){c.beginPath();c.moveTo(left+i/4*pw,top);c.lineTo(left+i/4*pw,top+ph);c.moveTo(left,top+i/4*ph);c.lineTo(left+pw,top+i/4*ph);c.stroke();}
    c.strokeStyle='#536878';c.beginPath();c.moveTo(left,top+ph);c.lineTo(left+pw,top);c.stroke();
    const colors=['#dce7ef','#ff7979','#6ce09a','#73baff'];c.strokeStyle=colors[curveChannel];c.lineWidth=3;c.beginPath();
    for(let x=0;x<256;x++){const px=left+x/255*pw,py=top+ph-curveValue(points,x)/255*ph;if(!x)c.moveTo(px,py);else c.lineTo(px,py);}c.stroke();
    points.forEach((p,i)=>{c.fillStyle=i===curveSelected?'#ffca62':colors[curveChannel];c.beginPath();c.arc(left+p[0]/255*pw,top+ph-p[1]/255*ph,6,0,Math.PI*2);c.fill();});
    c.fillStyle='#93a4b4';c.font='18px sans-serif';c.fillText('0',left, h-6);c.fillText('输入 → 255',w-122,h-6);
  };
  const commitTone=(now=false)=>{drawTone();clearTimeout(toneTimer);if(now)update(true);else toneTimer=setTimeout(()=>update(true),180);};
  const editCurve=(x,y)=>{
    const points=tone.channels[curveChannel],i=curveSelected;
    x=Math.round(Math.max(0,Math.min(255,x)));y=Math.round(Math.max(0,Math.min(255,y)));
    if(i===0)x=0;else if(i===points.length-1)x=255;else x=Math.max(points[i-1][0]+1,Math.min(points[i+1][0]-1,x));
    points[i]=[x,y];tone.enabled=true;commitTone();
  };
  const removeCurvePoint=()=>{const points=tone.channels[curveChannel];if(curveSelected>0&&curveSelected<points.length-1){points.splice(curveSelected,1);curveSelected=Math.min(curveSelected,points.length-1);commitTone(true);}};
  const canvasPosition=e=>{const r=curveCanvas.getBoundingClientRect();return {x:(e.clientX-r.left)*curveCanvas.width/r.width,y:(e.clientY-r.top)*curveCanvas.height/r.height};};
  curveCanvas.addEventListener('pointerdown',e=>{
    if(e.button!==0)return;const p=canvasPosition(e),pw=curveCanvas.width-46,ph=curveCanvas.height-48;
    if(p.x<28||p.x>28+pw||p.y<18||p.y>18+ph)return;
    const points=tone.channels[curveChannel];let nearest=-1,distance=18;
    points.forEach((v,i)=>{const d=Math.hypot(28+v[0]/255*pw-p.x,18+ph-v[1]/255*ph-p.y);if(d<distance){nearest=i;distance=d;}});
    const x=Math.round((p.x-28)/pw*255),y=Math.round((18+ph-p.y)/ph*255);
    if(nearest<0){nearest=points.findIndex(v=>v[0]===x);if(nearest<0){if(points.length>=16)return;nearest=points.findIndex(v=>v[0]>x);points.splice(nearest,0,[x,y]);}}
    curveSelected=nearest;curveDragging=true;curveCanvas.focus();curveCanvas.setPointerCapture(e.pointerId);editCurve(x,y);
  });
  curveCanvas.addEventListener('pointermove',e=>{if(!curveDragging)return;const p=canvasPosition(e);editCurve((p.x-28)/(curveCanvas.width-46)*255,(curveCanvas.height-30-p.y)/(curveCanvas.height-48)*255);});
  for(const event of ['pointerup','pointercancel','lostpointercapture'])curveCanvas.addEventListener(event,()=>{if(curveDragging){curveDragging=false;commitTone(true);}});
  curveCanvas.addEventListener('contextmenu',e=>{e.preventDefault();removeCurvePoint();});
  curveCanvas.addEventListener('keydown',e=>{if(e.key==='Delete'||e.key==='Backspace'){e.preventDefault();removeCurvePoint();}});
  byId('webCurveChannel').addEventListener('change',e=>{curveChannel=Number(e.target.value);curveSelected=0;drawTone();});
  byId('webCurveInput').addEventListener('change',e=>editCurve(Number(e.target.value),Number(byId('webCurveOutput').value)));
  byId('webCurveOutput').addEventListener('change',e=>editCurve(Number(byId('webCurveInput').value),Number(e.target.value)));
  byId('webCurveDelete').addEventListener('click',removeCurvePoint);
  byId('webCurvesEnabled').addEventListener('change',e=>{tone.enabled=e.target.checked;commitTone(true);});
  byId('webStfEnabled').addEventListener('change',e=>{tone.stfEnabled=e.target.checked;commitTone(true);});
  for(const id of ['webStfShadows','webStfMidtones','webStfHighlights'])byId(id).addEventListener('change',()=>{
    const next={...tone,stf:['webStfShadows','webStfMidtones','webStfHighlights'].map(id=>Number(byId(id).value)),stfEnabled:true};
    if(validTone(next)){tone=next;byId('webToneStatus').textContent='色调设置已保存。';commitTone(true);}else{byId('webToneStatus').textContent='STF 暗点必须小于亮点；中间调须在 0 与 1 之间。';}
  });
  byId('webCurveS').addEventListener('click',()=>{tone.channels[curveChannel]=[[0,0],[64,44],[192,212],[255,255]];curveSelected=1;tone.enabled=true;commitTone(true);});
  byId('webCurveReset').addEventListener('click',()=>{tone.channels[curveChannel]=[[0,0],[255,255]];curveSelected=0;commitTone(true);});
  byId('webToneReset').addEventListener('click',()=>{tone=blankTone();curveSelected=0;commitTone(true);});
  byId('webAutoStf').addEventListener('click',async e=>{
    e.currentTarget.disabled=true;byId('webToneStatus').textContent='正在从当前外显源图计算 STF…';
    try{
      const response=await fetch('/frame.jpg?layers=0&res=640&text=100&stroke=100&tone='+encodeTone(blankTone()),{cache:'no-store',signal:AbortSignal.timeout(8000)});
      if(!response.ok)throw new Error('当前无可用预览帧');const bitmap=await createImageBitmap(await response.blob());
      const sample=document.createElement('canvas'),scale=Math.min(256/bitmap.width,256/bitmap.height);sample.width=Math.max(1,Math.round(bitmap.width*scale));sample.height=Math.max(1,Math.round(bitmap.height*scale));const ctx=sample.getContext('2d',{willReadFrequently:true});ctx.drawImage(bitmap,0,0,sample.width,sample.height);bitmap.close();
      const pixels=ctx.getImageData(0,0,sample.width,sample.height).data,hist=Array(256).fill(0);for(let i=0;i<pixels.length;i+=4)hist[Math.round(.2126*pixels[i]+.7152*pixels[i+1]+.0722*pixels[i+2])]++;
      const percentile=f=>{let n=0;for(let i=0;i<256;i++){n+=hist[i];if(n>=pixels.length/4*f)return i;}return 255;};
      const s=percentile(.001)/255,h=percentile(.999)/255;if(h-s<.01)throw new Error('画面动态范围太小，请手动调整');
      const x=Math.max(.001,Math.min(.999,(percentile(.5)/255-s)/(h-s))),target=.25,m=(target*x-x)/(2*target*x-target-x);
      tone.stf=[s,Math.max(.0001,Math.min(.9999,m)),h];tone.stfEnabled=true;commitTone(true);byId('webToneStatus').textContent='已根据当前源图估计 STF；可继续手动微调。';
    }catch(error){byId('webToneStatus').textContent='自动 STF 失败：'+error.message;}finally{byId('webAutoStf').disabled=false;}
  });
  drawTone();
  byId('zoomIn').addEventListener('click', () => setZoom(zoom * 1.25));
  byId('zoomOut').addEventListener('click', () => setZoom(zoom / 1.25));
  byId('fitView').addEventListener('click', () => { zoom = 1; panX = panY = 0; render(); remember(); });
  byId('nativeView').addEventListener('click', () => { if (image.naturalWidth) setZoom(1 / layout().fit); });
  byId('fullscreen').addEventListener('click', () => { if (document.fullscreenElement) document.exitFullscreen?.().catch(() => {}); else viewport.requestFullscreen?.().catch(() => {}); });
  byId('resolution').addEventListener('change', event => { resolution = event.target.value; update(true); });
  for (const [control, output, name] of [['textScale','textValue','text'],['strokeScale','strokeValue','stroke']]) {
    byId(control).addEventListener('input', event => { byId(output).textContent = event.target.value + '%'; });
    byId(control).addEventListener('change', event => { if (name === 'text') text = Number(event.target.value); else stroke = Number(event.target.value); update(true); });
  }
  byId('resetAppearance').addEventListener('click', () => { resolution = 'source'; text = stroke = 100; zoom = 1; panX = panY = 0; update(true); });
  for (const check of checks) check.addEventListener('change', () => { const bit = Number(check.dataset.layer); selected = check.checked ? selected | bit : selected & ~bit; update(true); });
  byId('allLayers').addEventListener('click', () => { selected = all; update(true); });
  byId('noLayers').addEventListener('click', () => { selected = 0; update(true); });
  byId('toggleLayers').addEventListener('click', event => { const panel = byId('layersPanel'); panel.hidden = !panel.hidden; event.currentTarget.setAttribute('aria-expanded', String(!panel.hidden)); render(); });
  viewport.addEventListener('wheel', event => { event.preventDefault(); const rect = viewport.getBoundingClientRect(); setZoom(zoom * Math.pow(1.0015, -Math.max(-500, Math.min(500, event.deltaY))), event.clientX - rect.left, event.clientY - rect.top); }, {passive:false});
  viewport.addEventListener('dblclick', () => { zoom = 1; panX = panY = 0; render(); remember(); });
  const pointers = new Map(); let gesture;
  const startGesture = () => {
    const points = [...pointers.values()], box = layout();
    gesture = points.length >= 2 ? {distance:Math.hypot(points[0].x-points[1].x,points[0].y-points[1].y),zoom}
      : points.length ? {x:points[0].x,y:points[0].y,panX:panX*box.width,panY:panY*box.height} : null;
    viewport.classList.toggle('dragging', points.length > 0);
  };
  viewport.addEventListener('pointerdown', event => { if (event.button !== 0) return; viewport.setPointerCapture(event.pointerId); pointers.set(event.pointerId,{x:event.clientX,y:event.clientY}); startGesture(); });
  viewport.addEventListener('pointermove', event => {
    if (!pointers.has(event.pointerId) || !gesture) return;
    pointers.set(event.pointerId,{x:event.clientX,y:event.clientY}); const points = [...pointers.values()];
    if (points.length >= 2 && gesture.distance > 0) {
      const rect = viewport.getBoundingClientRect(); setZoom(gesture.zoom * Math.hypot(points[0].x-points[1].x,points[0].y-points[1].y)/gesture.distance,(points[0].x+points[1].x)/2-rect.left,(points[0].y+points[1].y)/2-rect.top);
    } else if (points.length === 1 && gesture.x !== undefined) {
      const box = layout(); panX = (gesture.panX + event.clientX - gesture.x) / box.width; panY = (gesture.panY + event.clientY - gesture.y) / box.height; render();
    }
  });
  for (const eventName of ['pointerup','pointercancel','lostpointercapture']) viewport.addEventListener(eventName, event => { if (pointers.delete(event.pointerId)) { startGesture(); remember(); } });
  new ResizeObserver(render).observe(viewport); image.addEventListener('load', render); document.addEventListener('fullscreenchange', render);
  image.addEventListener('error', () => { clearTimeout(reconnect); reconnect = setTimeout(() => { streamQuery = ''; update(false); }, 3000); });
  let overlayBusy = false;
  const refreshOverlay = async () => {
    if (overlayBusy) return;
    overlayBusy = true;
    try {
      const response = await fetch(body.dataset.overlayUrl, {cache:'no-store', signal:AbortSignal.timeout(4000)});
      if (response.ok) {
        const next = await response.json();
        if (next && typeof next === 'object') {
          overlayData = next;
          const nextReference = next.referenceImage?.url || '';
          if (nextReference && nextReference !== referenceUrl) {
            referenceUrl = nextReference; referenceImage.onload = drawOverlay; referenceImage.src = nextReference;
          } else if (!nextReference && referenceUrl) {
            referenceUrl = ''; referenceImage.removeAttribute('src');
          }
          const nextLunarReference = next.lunarReferenceImage?.url || '';
          if (nextLunarReference && nextLunarReference !== lunarReferenceUrl) {
            lunarReferenceUrl = nextLunarReference; lunarReferenceImage.onload = drawOverlay; lunarReferenceImage.src = nextLunarReference;
          } else if (!nextLunarReference && lunarReferenceUrl) {
            lunarReferenceUrl = ''; lunarReferenceImage.removeAttribute('src');
          }
          drawOverlay();
        }
      }
    } catch (_) {
    } finally {
      overlayBusy = false;
    }
  };
  refreshOverlay(); setInterval(refreshOverlay, 1000);
  update(false);
})();
