// This expression runs in the ChatGPT Browser session with its approved browser handle.
// It selects or creates one tab. It never types, clicks, posts or takes over another session.
(async (browser, request) => {
  const {url, mode = "existing", readOnly = false, allowInspectionCopy = false} = request || {};
  function parse(raw) {
    if (typeof raw !== "string" || !/^https:\/\//i.test(raw) || /[\s\\\x00-\x1f\x7f]/.test(raw)) return;
    try {
      const u = new URL(raw);
      if (u.protocol !== "https:" || u.username || u.password || /^[^/]+\/\/[^/]*@/.test(raw)) return;
      return u;
    } catch { return; }
  }
  function reel(u) {
    if (!u || u.origin !== "https://www.facebook.com") return;
    const tracking = new Set(["ref", "refsrc", "fbclid", "mibextid", "utm_source", "utm_medium", "utm_campaign"]);
    if (u.hash || [...u.searchParams.keys()].some(k => !tracking.has(k))) return;
    return /^\/reel\/([0-9]+)\/?$/.exec(u.pathname)?.[1];
  }
  const target = parse(url);
  if (!target || !["existing", "new"].includes(mode) ||
      typeof readOnly !== "boolean" || typeof allowInspectionCopy !== "boolean")
    return {status:"invalid_target"};

  const video = reel(target);
  const match = raw => {
    const current = parse(raw);
    return !!current && (current.href === target.href || (!!video && reel(current) === video));
  };
  const refusal = error => /denied|permission|forbidden|not authorized|rejected|blocked by|not allowed|approval required/i.test(String(error?.message ?? error));
  const busy = error => /already (?:part of|claimed by|in) (?:a |an |another )?browser session/i.test(String(error?.message ?? error));
  const fail = error => refusal(error) ? "permission_denied" : "unavailable";
  if (!browser) return {status:"unavailable"};
  let tab, owned = false, inspectionOnly = readOnly, destination = target.href;
  // Inspection never hands out an editable tab, even on a failed navigation.
  const view = () => {
    if (!tab) return;
    const ensure = async () => {
      if (!match(await tab.url())) throw Error("target_changed");
    };
    return Object.freeze({
      id:tab.id,
      url:() => tab.url(),
      playwright:Object.freeze({domSnapshot:async () => {
        await ensure();
        const current = await tab.playwright.domSnapshot();
        await ensure();
        return current;
      }}),
      ...(owned ? {close:() => tab.close()} : {})
    });
  };
  if (mode === "existing") {
    if (!browser.user?.openTabs || !browser.user?.claimTab) return {status:"unavailable"};
    let rows;
    try {
      rows = (await browser.user.openTabs()).filter(item => match(item?.url));
    } catch (error) { return {status:fail(error)}; }
    if (rows.length !== 1) return {status:rows.length ? "ambiguous" : "missing"};
    try {
      tab = await browser.user.claimTab(rows[0]);
      if (!tab) return {status:"unavailable"};
    } catch (error) {
      if (refusal(error) || !busy(error)) return {status:fail(error)};
      if (!readOnly || !allowInspectionCopy || !video)
        return {status:"busy"};
      destination = "https://www.facebook.com/reel/" + video;
      inspectionOnly = true;
    }
  }
  if (!tab) {
    if (!browser.tabs?.new) return {status:"unavailable"};
    try {
      tab = await browser.tabs.new();
      owned = true;
      await tab.goto(destination);
    } catch (error) {
      return {status:refusal(error) ? "permission_denied" : "outcome_unknown",
              tab:view(), owned, inspectionOnly:true, retrySafe:false};
    }
  }
  try {
    if (!match(await tab.url()))
      return {status:"target_changed",tab:view(),owned,inspectionOnly:true,retrySafe:false};
  } catch (error) {
    return {status:fail(error),tab:view(),owned,inspectionOnly:true,retrySafe:false};
  }
  return {status:"ready",tab:inspectionOnly ? view() : tab,owned,inspectionOnly};
})
