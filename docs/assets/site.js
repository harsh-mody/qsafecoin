// Download page: pick the right build for the visitor's OS from the latest GitHub release.
(function () {
  var REPO = 'harsh-mody/qsafecoin';
  var box = document.getElementById('downloads');
  if (!box) return;
  var ua = navigator.userAgent, plat = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || '';
  var os = /Win/i.test(plat + ua) ? 'windows' : /Mac/i.test(plat + ua) ? 'mac' : /Linux|X11/i.test(plat + ua) ? 'linux' : '';
  var builds = [
    { id: 'aarch64-apple-darwin', os: 'mac', name: 'macOS', note: 'Apple silicon (M1 and newer)' },
    { id: 'x86_64-apple-darwin', os: 'mac', name: 'macOS', note: 'Intel' },
    { id: 'x86_64-unknown-linux-gnu', os: 'linux', name: 'Linux', note: 'x86-64' },
    { id: 'x86_64-pc-windows-msvc', os: 'windows', name: 'Windows', note: '64-bit' }
  ];
  function render(assets, tag) {
    box.innerHTML = '';
    builds.forEach(function (b) {
      var a = assets.filter(function (x) { return x.name.indexOf(b.id) > -1 && !/\.sha256$/.test(x.name); })[0];
      var el = document.createElement('a');
      el.href = a ? a.browser_download_url : 'https://github.com/' + REPO + '/releases/latest';
      el.innerHTML = '<b>' + b.name + '</b><small>' + b.note + (tag ? ' · ' + tag : '') + '</small>';
      if (b.os === os && (b.id.indexOf('aarch64') > -1 || os !== 'mac')) el.className = 'rec';
      box.appendChild(el);
    });
  }
  render([], '');
  fetch('https://api.github.com/repos/' + REPO + '/releases/latest', { headers: { Accept: 'application/vnd.github+json' } })
    .then(function (r) { return r.ok ? r.json() : Promise.reject(r.status); })
    .then(function (rel) { render(rel.assets || [], rel.tag_name); var s = document.getElementById('latest'); if (s) s.textContent = rel.tag_name; })
    .catch(function () { /* fall back to the releases page links already rendered */ });
})();
