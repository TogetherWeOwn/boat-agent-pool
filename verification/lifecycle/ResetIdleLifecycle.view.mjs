export const title = "Host reset, idle timer, and start recovery lifecycle";

export const state = (v) => {
  if (v.agent === "resumed") return "Agent resumed once";
  if (v.host === "stopping") return "Stopping for long wait";
  if (v.host === "stopped" && v.fail_count > 0) return "Stopped in retry backoff";
  if (v.host === "stopped") return "Stopped with reset stored";
  if (v.host === "starting") return "Starting once for wake";
  if (v.idle_until >= Math.max(v.reset_at, v.woke_at) + 2) return "Running, idle timer extended";
  return "Running, agent waiting";
};

export const group = (v) => {
  if (v.agent === "resumed") return "resumed";
  if (v.host === "stopped" || v.host === "stopping") return "parked";
  if (v.host === "starting") return "waking";
  return "active";
};

export const colors = {
  active: "blue",
  parked: "tan",
  waking: "orange",
  resumed: "teal",
};

export const step = (action, from, to) => {
  if (action === "Done") return null;
  if (action === "TickNoop") return "controller holds";
  if (action === "AdvanceTime") return "time advances";
  if (action === "TickExtend") return "extend idle TTL past reset grace";
  if (action === "TickStop") return "stop host for long wait";
  if (action === "StopComplete") return "host finishes stopping";
  if (action === "TickStartReset") return "start host for reset";
  if (action === "TickStartShortage") return "start host for shortage";
  if (action === "StartComplete" && from.start_reason === "shortage") return "host comes online for shortage";
  if (action === "StartComplete") return "host comes online with fresh TTL";
  if (action === "StartFail") return "start fails, enter backoff";
  if (action === "BoatIdleExpire") return "Boat idle timer stops host";
  if (action === "AgentResume") return "waiting agent resumes once";
  return action;
};
