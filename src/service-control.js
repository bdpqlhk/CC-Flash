export async function checkedCommand(invoke, command, args, failure) {
  const result = await invoke(command, args);
  if (result?.ok !== true) throw new Error(result?.error || failure);
  return result;
}

export async function optIntoLan(invoke, requestPin, applyPin) {
  if (requestPin) {
    const result = await checkedCommand(invoke, "set_access_pin_cmd", { enable: true }, "访问令牌未开启");
    if (typeof result.pin !== "string" || !/^\d{6}$/.test(result.pin)) {
      throw new Error("未收到有效配对码，未开启局域网访问");
    }
    applyPin(result.pin);
  }
  const result = await checkedCommand(invoke, "set_open_lan_cmd", { open: true }, "局域网设置未保存");
  if (result.openLan !== true) throw new Error("局域网设置未保存");
}
