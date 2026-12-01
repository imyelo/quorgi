const byName = (root, name) => root.querySelector(`[data-pencil-name="${name}"]`);
const wrapper = document.body.firstElementChild;
const [overview, detail] = wrapper.children;
overview.dataset.accountOverview = "true";
detail.dataset.accountExpanded = "true";
const rows = [...overview.querySelectorAll('[data-pencil-name$=" account"]')];
const title = byName(detail, 'Account name');
const stage = byName(detail, 'Focused account stage');
const prev = byName(detail, 'Previous account preview');
const next = byName(detail, 'Next account preview');
const back = byName(detail, 'Back button');
let index = 0;
let busy = false;
let scale;
function resize() {
  const active = detail.hidden ? overview : detail;
  const canvasWidth = detail.hidden ? 1090 : Math.min(1090, Math.max(660, innerWidth));
  wrapper.style.setProperty('width', canvasWidth + 'px', 'important');
  detail.style.width = canvasWidth + 'px';
  const density = Math.max(0, Math.min(1, (canvasWidth - 660) / 430));
  detail.style.setProperty('--identity-width', (146 + 59 * density) + 'px');
  detail.style.setProperty('--window-width', (80 + 45 * density) + 'px');
  detail.style.setProperty('--reset-width', (140 + 114 * density) + 'px');
  detail.style.setProperty('--preview-identity', (canvasWidth < 950 ? 150 : 205) + 'px');
  detail.style.setProperty('--preview-window', (canvasWidth < 950 ? 90 : 125) + 'px');
  detail.style.setProperty('--preview-reset', (canvasWidth < 950 ? 85 : 124) + 'px');
  detail.style.setProperty('--preview-age', (canvasWidth < 950 ? 100 : 130) + 'px');
  detail.style.setProperty('--preview-meter', (canvasWidth < 900 ? 38 : 78) + 'px');
  for (const meter of detail.querySelectorAll('[data-pencil-name^="Window "][data-pencil-name$="quota scale"]')) {
    if (meter.hidden) continue;
    const count = Math.max(1, Math.min(50, Math.floor((meter.clientWidth + 2) / 4)));
    const percentage = parseFloat(meter.parentElement.querySelector('[data-pencil-name$="percentage"]')?.textContent || '0');
    [...meter.children].forEach((bar,k) => {
      bar.hidden = k >= count;
      bar.style.height = (k % Math.max(1, Math.floor(count / 10)) === 0 ? 16 : 11) + 'px';
      bar.style.backgroundColor = k < Math.round(percentage / 100 * count) ? '#7aa2f7' : '#3b4261';
    });
  }
  scale = Math.min(innerWidth / canvasWidth, innerHeight / Math.max(318, active.scrollHeight));
  wrapper.style.transform = 'scale(' + scale + ')';
}
detail.style.left = '0';
detail.hidden = true;
resize();
addEventListener('resize', resize);
const detailContent = byName(detail, 'Window content');
const readings = byName(detail, 'Account readings');
detail.style.height = 'auto';
detailContent.style.flex = 'none';
stage.style.flex = 'none';
stage.style.height = 'auto';
readings.style.height = 'auto';
function button(element, label, action) {
  element.setAttribute('role', 'button');
  element.setAttribute('aria-label', label);
  element.tabIndex = 0;
  element.onclick = action;
  element.onkeydown = event => {
    if (['Enter', ' '].includes(event.key)) {
      event.preventDefault();
      action();
    }
  };
}
function preview(element, row) {
  element.hidden = !row;
  if (!row) return;
  const copy = row.cloneNode(true);
  copy.removeAttribute('role');
  copy.removeAttribute('tabindex');
  copy.querySelector('[data-pencil-name="Banked resets cell"]').remove();
  copy.style.padding = '0';
  for (const track of copy.querySelectorAll('[data-pencil-name="Remaining quota scale"]')) {
    const amount = byName(track, 'Remaining amount');
    const value = byName(track.parentElement, 'Remaining');
    if (amount && value) amount.style.width = Math.max(0, Math.min(100, parseFloat(value.textContent) || 0)) + '%';
  }
  element.firstElementChild.replaceWith(copy);
  element.setAttribute('aria-label', byName(row, 'Account').textContent.trim());
}
function render(i) {
  index = i;
  const row = rows[i];
  const value = name => byName(row, name)?.textContent.trim();
  title.textContent = value('Account');
  byName(detail,'Provider and plan').textContent = value('Provider');
  byName(stage,'Status').textContent = value('Status') || value('Age');
  byName(stage,'Status').style.color = value('Status') ? '#e9bb62' : '#a9b1d6';
  byName(stage,'Last successful observation').hidden = !value('Status');
  byName(stage,'Reset cards').hidden = !value('Upcoming reset expiry');
  const values = name => [...row.querySelectorAll(`[data-pencil-name="${name}"]`)].map(n=>n.textContent.trim());
  const labels = values('Window');
  const amounts = [...values('Remaining'), ...values('Available')];
  for (let j=0; j<2; j++) {
    const part = suffix => byName(stage, 'Window '+(j+1)+' '+suffix);
    const reading = part('quota reading');
    reading.hidden = reading.nextElementSibling.hidden = !labels[j];
    if (!labels[j]) continue;
    part('label').textContent = labels[j];
    part('percentage').textContent = amounts[j];
    part('reset interval').textContent = values('Reset')[j];
    const meter = part('quota scale');
    meter.hidden = !amounts[j].endsWith('%');
    [...meter.children].forEach((bar,k) => {
      bar.style.backgroundColor = k < meter.children.length * parseFloat(amounts[j])/100 ? '#7aa2f7' : '#3b4261';
    });
  }
  byName(stage,'Remaining heading').textContent = value('Available') ? 'Balance' : 'Remaining';
  preview(prev,rows[i-1]);
  preview(next,rows[i+1]);
  requestAnimationFrame(resize);
}
async function transitionAccount(i, expanding) {
  const row = rows[i];
  if (expanding) render(i);
  const switchView = () => {
    overview.hidden = expanding;
    detail.hidden = !expanding;
    resize();
  };
  if (matchMedia('(prefers-reduced-motion: reduce)').matches || !document.startViewTransition) {
    switchView();
    return;
  }

  const pairs = [];
  function pair(source, target) {
    if (source && target) pairs.push(expanding ? [source, target] : [target, source]);
  }
  pair(byName(overview, 'Window controls'), byName(detail, 'Window controls'));
  pair(byName(row, 'Upcoming reset expiry'), byName(stage, 'Card expiry'));
  pair(byName(row, 'Account'), title);
  pair(byName(row, 'Provider'), byName(stage, 'Provider and plan'));
  pair(byName(row, 'Status') || byName(row, 'Age'), byName(stage, 'Status'));
  pair(rows[i-1], prev.firstElementChild);
  pair(rows[i+1], next.firstElementChild);

  const fields = [
    ['Window', 'label'], ['Remaining', 'percentage'], ['Available', 'percentage'],
    ['Reset', 'reset interval'], ['Remaining quota scale', 'quota scale']
  ];
  for (const [source, target] of fields) {
    row.querySelectorAll(`[data-pencil-name="${source}"]`).forEach((node, j) => {
      pair(node, byName(stage, `Window ${j + 1} ${target}`));
    });
  }
  pairs.forEach(([source], j) => source.style.viewTransitionName = 'account-part-' + j);
  try {
    await document.startViewTransition(() => {
      switchView();
      pairs.forEach(([source, target], j) => {
        source.style.viewTransitionName = '';
        target.style.viewTransitionName = 'account-part-' + j;
      });
    }).finished;
  } finally {
    for (const [source, target] of pairs) {
      source.style.viewTransitionName = target.style.viewTransitionName = '';
    }
  }
}
async function openAccount(i, direction=0) {
  if (busy || !rows[i]) return;
  busy = true;
  try {
    const duration = matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 320;
    if (!direction) {
      await transitionAccount(i, true);
      back.focus({preventScroll:true});
      return;
    }
    const source = byName(direction<0 ? prev : next, 'Account');
    const origin = source.getBoundingClientRect();
    const options = {duration, easing:'cubic-bezier(.2,.75,.25,1)'};
    await stage.animate([{opacity:1},{opacity:0,transform:'translateY('+(-direction*50)+'px)'}],{...options,duration:duration*.4}).finished;
    overview.hidden = true;
    detail.hidden = false;
    render(i);
    const dest = title.getBoundingClientRect();
    const x = (origin.x-dest.x)/scale;
    const y = (origin.y-dest.y)/scale;
    title.style.transformOrigin = 'top left';
    const glide = title.animate([{transform:`translate(${x}px,${y}px) scale(.47)`},{transform:'none'}],options);
    for (const node of [byName(stage,'Account readings'), prev, next, byName(stage,'Observation state'), byName(stage,'Provider and plan')]) {
      node.animate([{opacity:0,transform:'translateY('+direction*46+'px)'},{opacity:1,transform:'none'}],options);
    }
    await glide.finished;
    back.focus({preventScroll:true});
  } finally { busy = false; }
}
rows.forEach((row,i)=>button(row,byName(row,'Account').textContent.trim(),()=>openAccount(i)));
button(byName(overview, 'Open settings'), 'Open settings', () => {
  location.href = 'settings-navigation-prototype.html';
});
button(prev,'Previous account',()=>openAccount(index-1,-1));
button(next,'Next account',()=>openAccount(index+1,1));
button(back,'Back to all accounts',async ()=>{
  if (busy) return;
  busy = true;
  try {
    await transitionAccount(index, false);
    rows[index].focus({preventScroll:true});
  } finally { busy = false; }
});
