---- MODULE ResetIdleLifecycle ----
EXTENDS Naturals

CONSTANTS EARLY, WORTH, GRACE, MARGIN, TTL, MAX_T

VARIABLES
    now,
    host,
    idle_until,
    agent,
    reset_at,
    pending_reset,
    later_reset,
    short,
    ticked,
    starts,
    resumes,
    early_stop,
    ttl_shortened

vars == <<now, host, idle_until, agent, reset_at, pending_reset, later_reset, short, ticked, starts, resumes, early_stop, ttl_shortened>>

Max(a, b) == IF a >= b THEN a ELSE b
Min(a, b) == IF a <= b THEN a ELSE b

TelemetryReset ==
    IF agent = "waiting" /\ now < reset_at THEN reset_at
    ELSE IF later_reset THEN reset_at + WORTH + 2
    ELSE 0

ObservedPending ==
    IF host /= "running" THEN pending_reset
    ELSE IF agent = "resumed" THEN TelemetryReset
    ELSE IF pending_reset /= 0 /\ now >= pending_reset /\ now <= pending_reset + GRACE THEN
        IF TelemetryReset /= 0 THEN Min(pending_reset, TelemetryReset) ELSE pending_reset
    ELSE TelemetryReset

BaseFloor == now + MARGIN + 1

RequiredIdle ==
    IF agent = "waiting" /\ ObservedPending /= 0
    THEN Max(BaseFloor, ObservedPending + GRACE + MARGIN)
    ELSE BaseFloor

MustExtend ==
    \/ idle_until < BaseFloor
    \/ (RequiredIdle <= now + TTL /\ idle_until < RequiredIdle)

WorthStopping ==
    /\ ~short
    /\ agent = "waiting"
    /\ ObservedPending /= 0
    /\ ObservedPending > now + WORTH

NeedsKeepAlive ==
    \/ agent = "resumed"
    \/ (ObservedPending /= 0 /\ ~WorthStopping)

Init ==
    /\ now = 0
    /\ agent = "waiting"
    /\ resumes = 0
    /\ starts = 0
    /\ early_stop = FALSE
    /\ ttl_shortened = FALSE
    /\ ticked = FALSE
    /\ short \in {FALSE, TRUE}
    /\ later_reset \in {FALSE, TRUE}
    /\ \/ /\ host = "running"
          /\ reset_at = 2
          /\ pending_reset = 2
          /\ idle_until \in {1, 2, 3}
       \/ /\ host = "running"
          /\ reset_at = 4
          /\ pending_reset = 4
          /\ idle_until \in {2, 5}
       \/ /\ host = "stopped"
          /\ reset_at = 2
          /\ pending_reset = 2
          /\ idle_until = 0

TickExtend ==
    /\ ~ticked
    /\ host = "running"
    /\ NeedsKeepAlive
    /\ MustExtend
    /\ idle_until' = now + TTL
    /\ ttl_shortened' = (ttl_shortened \/ (now + TTL <= idle_until))
    /\ pending_reset' = ObservedPending
    /\ ticked' = TRUE
    /\ UNCHANGED <<now, host, agent, reset_at, later_reset, short, starts, resumes, early_stop>>

TickStop ==
    /\ ~ticked
    /\ host = "running"
    /\ WorthStopping
    /\ host' = "stopping"
    /\ idle_until' = 0
    /\ pending_reset' = ObservedPending
    /\ early_stop' = (early_stop \/ (agent = "waiting" /\ reset_at <= now + WORTH))
    /\ ticked' = TRUE
    /\ UNCHANGED <<now, agent, reset_at, later_reset, short, starts, resumes, ttl_shortened>>

TickStart ==
    /\ ~ticked
    /\ host = "stopped"
    /\ ((pending_reset /= 0 /\ pending_reset <= now + EARLY) \/ short)
    /\ host' = "starting"
    /\ starts' = starts + 1
    /\ ticked' = TRUE
    /\ UNCHANGED <<now, idle_until, agent, reset_at, pending_reset, later_reset, short, resumes, early_stop, ttl_shortened>>

TickNoop ==
    /\ ~ticked
    /\ ~(host = "running" /\ NeedsKeepAlive /\ MustExtend)
    /\ ~(host = "running" /\ WorthStopping)
    /\ ~(host = "stopped" /\ ((pending_reset /= 0 /\ pending_reset <= now + EARLY) \/ short))
    /\ pending_reset' = ObservedPending
    /\ ticked' = TRUE
    /\ UNCHANGED <<now, host, idle_until, agent, reset_at, later_reset, short, starts, resumes, early_stop, ttl_shortened>>

StartComplete ==
    /\ host = "starting"
    /\ host' = "running"
    /\ idle_until' = now + TTL
    /\ UNCHANGED <<now, agent, reset_at, pending_reset, later_reset, short, ticked, starts, resumes, early_stop, ttl_shortened>>

StopComplete ==
    /\ host = "stopping"
    /\ host' = "stopped"
    /\ UNCHANGED <<now, idle_until, agent, reset_at, pending_reset, later_reset, short, ticked, starts, resumes, early_stop, ttl_shortened>>

BoatIdleExpire ==
    /\ host = "running"
    /\ now >= idle_until
    /\ host' = "stopped"
    /\ idle_until' = 0
    /\ early_stop' = (early_stop \/ (agent = "waiting" /\ reset_at <= now + WORTH))
    /\ UNCHANGED <<now, agent, reset_at, pending_reset, later_reset, short, ticked, starts, resumes, ttl_shortened>>

AgentResume ==
    /\ host = "running"
    /\ agent = "waiting"
    /\ now >= reset_at
    /\ agent' = "resumed"
    /\ resumes' = resumes + 1
    /\ UNCHANGED <<now, host, idle_until, reset_at, pending_reset, later_reset, short, ticked, starts, early_stop, ttl_shortened>>

AdvanceTime ==
    /\ now < MAX_T
    /\ ticked
    /\ host /= "stopping"
    /\ ~(host = "starting" /\ now >= reset_at)
    /\ ~(host = "running" /\ agent = "waiting" /\ now >= reset_at + GRACE)
    /\ now' = now + 1
    /\ ticked' = FALSE
    /\ UNCHANGED <<host, idle_until, agent, reset_at, pending_reset, later_reset, short, starts, resumes, early_stop, ttl_shortened>>

Done ==
    /\ now = MAX_T
    /\ ticked
    /\ host \in {"running", "stopped"}
    /\ UNCHANGED vars

Next ==
    \/ TickExtend
    \/ TickStop
    \/ TickStart
    \/ TickNoop
    \/ StartComplete
    \/ StopComplete
    \/ BoatIdleExpire
    \/ AgentResume
    \/ AdvanceTime
    \/ Done

NoEarlyStop == ~early_stop
NoTtlShortening == ~ttl_shortened
NoDoubleStart == starts <= 1
NoStrandedReset == (agent = "waiting" /\ host \in {"stopped", "stopping"}) => pending_reset /= 0
SingleResume == resumes <= 1
TerminalResumed == (now = MAX_T /\ ticked) => (agent = "resumed" /\ resumes = 1)
====
