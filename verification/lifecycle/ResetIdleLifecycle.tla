---- MODULE ResetIdleLifecycle ----
EXTENDS Naturals

CONSTANTS EARLY, WORTH, GRACE, MARGIN, TTL, BACKOFF, MAX_FAILS, MAX_T

VARIABLES
    now,
    host,
    idle_until,
    woke_at,
    agent,
    reset_at,
    pending_reset,
    later_reset,
    short,
    start_reason,
    started_at,
    reset_backoff,
    shortage_backoff,
    fail_count,
    ticked,
    successful_starts,
    resumes,
    early_stop,
    ttl_shortened,
    backoff_violated,
    inflight_double_start

vars == <<
    now, host, idle_until, woke_at, agent, reset_at, pending_reset, later_reset,
    short, start_reason, started_at, reset_backoff, shortage_backoff, fail_count,
    ticked, successful_starts, resumes, early_stop, ttl_shortened,
    backoff_violated, inflight_double_start
>>

Max(a, b) == IF a >= b THEN a ELSE b

GraceDeadline(r) == Max(r, woke_at) + GRACE

TelemetryReset ==
    IF agent = "waiting" /\ now < reset_at THEN reset_at
    ELSE IF later_reset THEN reset_at + WORTH + 2
    ELSE 0

ObservedPending ==
    IF host /= "running" THEN pending_reset
    ELSE IF agent = "resumed" THEN
        IF TelemetryReset /= 0 /\ now <= GraceDeadline(TelemetryReset) THEN TelemetryReset ELSE 0
    ELSE IF pending_reset /= 0 /\ now >= pending_reset /\ now <= GraceDeadline(pending_reset) THEN
        IF TelemetryReset /= 0 /\ TelemetryReset < pending_reset THEN TelemetryReset ELSE pending_reset
    ELSE IF TelemetryReset /= 0 /\ now <= GraceDeadline(TelemetryReset) THEN TelemetryReset
    ELSE 0

BaseFloor == now + MARGIN + 1

RequiredIdle ==
    IF agent = "waiting" /\ ObservedPending /= 0
    THEN Max(BaseFloor, GraceDeadline(ObservedPending) + MARGIN)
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

ResetStartReady ==
    /\ pending_reset /= 0
    /\ pending_reset <= now + EARLY
    /\ now >= reset_backoff

ShortageStartReady ==
    /\ short
    /\ ~ResetStartReady
    /\ now >= shortage_backoff

Init ==
    /\ now = 0
    /\ woke_at = 0
    /\ agent = "waiting"
    /\ resumes = 0
    /\ successful_starts = 0
    /\ start_reason = "none"
    /\ started_at = 0
    /\ reset_backoff = 0
    /\ shortage_backoff = 0
    /\ fail_count = 0
    /\ early_stop = FALSE
    /\ ttl_shortened = FALSE
    /\ backoff_violated = FALSE
    /\ inflight_double_start = FALSE
    /\ ticked = FALSE
    /\ \/ /\ host = "running"
          /\ reset_at = 2
          /\ pending_reset = 2
          /\ idle_until \in {1, 2, 3}
          /\ short = FALSE
          /\ later_reset \in {FALSE, TRUE}
       \/ /\ host = "running"
          /\ reset_at = 4
          /\ pending_reset = 4
          /\ idle_until = 5
          /\ short = TRUE
          /\ later_reset = FALSE
       \/ /\ host = "running"
          /\ reset_at = 4
          /\ pending_reset = 4
          /\ idle_until = 2
          /\ short = FALSE
          /\ later_reset = TRUE
       \/ /\ host = "stopped"
          /\ reset_at = 2
          /\ pending_reset = 2
          /\ idle_until = 0
          /\ short = FALSE
          /\ later_reset = FALSE
       \/ /\ host = "stopped"
          /\ reset_at = 4
          /\ pending_reset = 4
          /\ idle_until = 0
          /\ short = TRUE
          /\ later_reset = FALSE

TickExtend ==
    /\ ~ticked
    /\ host = "running"
    /\ NeedsKeepAlive
    /\ MustExtend
    /\ idle_until' = now + TTL
    /\ ttl_shortened' = (ttl_shortened \/ (now + TTL <= idle_until))
    /\ pending_reset' = ObservedPending
    /\ ticked' = TRUE
    /\ UNCHANGED <<
        now, host, woke_at, agent, reset_at, later_reset, short, start_reason,
        started_at, reset_backoff, shortage_backoff, fail_count,
        successful_starts, resumes, early_stop, backoff_violated,
        inflight_double_start
       >>

TickStop ==
    /\ ~ticked
    /\ host = "running"
    /\ WorthStopping
    /\ host' = "stopping"
    /\ idle_until' = 0
    /\ pending_reset' = ObservedPending
    /\ early_stop' = (early_stop \/ (agent = "waiting" /\ reset_at <= now + WORTH))
    /\ ticked' = TRUE
    /\ UNCHANGED <<
        now, woke_at, agent, reset_at, later_reset, short, start_reason,
        started_at, reset_backoff, shortage_backoff, fail_count,
        successful_starts, resumes, ttl_shortened, backoff_violated,
        inflight_double_start
       >>

TickStartReset ==
    /\ ~ticked
    /\ host = "stopped"
    /\ ResetStartReady
    /\ inflight_double_start' = (inflight_double_start \/ host = "starting")
    /\ host' = "starting"
    /\ start_reason' = "reset"
    /\ started_at' = now
    /\ backoff_violated' = (backoff_violated \/ now < reset_backoff)
    /\ ticked' = TRUE
    /\ UNCHANGED <<
        now, idle_until, woke_at, agent, reset_at, pending_reset, later_reset,
        short, reset_backoff, shortage_backoff, fail_count, successful_starts,
        resumes, early_stop, ttl_shortened
       >>

TickStartShortage ==
    /\ ~ticked
    /\ host = "stopped"
    /\ ShortageStartReady
    /\ inflight_double_start' = (inflight_double_start \/ host = "starting")
    /\ host' = "starting"
    /\ start_reason' = "shortage"
    /\ started_at' = now
    /\ backoff_violated' = (backoff_violated \/ now < shortage_backoff)
    /\ ticked' = TRUE
    /\ UNCHANGED <<
        now, idle_until, woke_at, agent, reset_at, pending_reset, later_reset,
        short, reset_backoff, shortage_backoff, fail_count, successful_starts,
        resumes, early_stop, ttl_shortened
       >>

TickNoop ==
    /\ ~ticked
    /\ ~(host = "running" /\ NeedsKeepAlive /\ MustExtend)
    /\ ~(host = "running" /\ WorthStopping)
    /\ ~(host = "stopped" /\ (ResetStartReady \/ ShortageStartReady))
    /\ pending_reset' = ObservedPending
    /\ ticked' = TRUE
    /\ UNCHANGED <<
        now, host, idle_until, woke_at, agent, reset_at, later_reset, short,
        start_reason, started_at, reset_backoff, shortage_backoff, fail_count,
        successful_starts, resumes, early_stop, ttl_shortened, backoff_violated,
        inflight_double_start
       >>

StartComplete ==
    /\ host = "starting"
    /\ ~(start_reason = "shortage" /\ reset_at = 4 /\ fail_count < 1)
    /\ (fail_count = MAX_FAILS \/ now = started_at)
    /\ host' = "running"
    /\ idle_until' = now + TTL
    /\ woke_at' = now
    /\ reset_backoff' = 0
    /\ shortage_backoff' = 0
    /\ start_reason' = "none"
    /\ started_at' = 0
    /\ successful_starts' = successful_starts + 1
    /\ UNCHANGED <<
        now, agent, reset_at, pending_reset, later_reset, short, fail_count,
        ticked, resumes, early_stop, ttl_shortened, backoff_violated,
        inflight_double_start
       >>

StartFail ==
    /\ host = "starting"
    /\ fail_count < MAX_FAILS
    /\ now > started_at
    /\ ticked
    /\ host' = "stopped"
    /\ fail_count' = fail_count + 1
    /\ reset_backoff' = IF start_reason = "reset" THEN now + BACKOFF ELSE reset_backoff
    /\ shortage_backoff' = IF start_reason = "shortage" THEN now + BACKOFF ELSE shortage_backoff
    /\ short' = IF start_reason = "shortage" THEN FALSE ELSE short
    /\ start_reason' = "none"
    /\ started_at' = 0
    /\ UNCHANGED <<
        now, idle_until, woke_at, agent, reset_at, pending_reset, later_reset,
        ticked, successful_starts, resumes, early_stop, ttl_shortened,
        backoff_violated, inflight_double_start
       >>

StopComplete ==
    /\ host = "stopping"
    /\ host' = "stopped"
    /\ UNCHANGED <<
        now, idle_until, woke_at, agent, reset_at, pending_reset, later_reset,
        short, start_reason, started_at, reset_backoff, shortage_backoff,
        fail_count, ticked, successful_starts, resumes, early_stop,
        ttl_shortened, backoff_violated, inflight_double_start
       >>

BoatIdleExpire ==
    /\ host = "running"
    /\ now >= idle_until
    /\ host' = "stopped"
    /\ idle_until' = 0
    /\ early_stop' = (early_stop \/ (agent = "waiting" /\ reset_at <= now + WORTH))
    /\ UNCHANGED <<
        now, woke_at, agent, reset_at, pending_reset, later_reset, short,
        start_reason, started_at, reset_backoff, shortage_backoff, fail_count,
        ticked, successful_starts, resumes, ttl_shortened, backoff_violated,
        inflight_double_start
       >>

AgentResume ==
    /\ host = "running"
    /\ agent = "waiting"
    /\ now >= reset_at
    /\ agent' = "resumed"
    /\ resumes' = resumes + 1
    /\ UNCHANGED <<
        now, host, idle_until, woke_at, reset_at, pending_reset, later_reset,
        short, start_reason, started_at, reset_backoff, shortage_backoff,
        fail_count, ticked, successful_starts, early_stop, ttl_shortened,
        backoff_violated, inflight_double_start
       >>

AdvanceTime ==
    /\ now < MAX_T
    /\ ticked
    /\ host /= "stopping"
    /\ ~(host = "starting" /\ (now > started_at \/ fail_count = MAX_FAILS))
    /\ ~(host = "running" /\ agent = "waiting" /\ now >= GraceDeadline(reset_at))
    /\ now' = now + 1
    /\ ticked' = FALSE
    /\ UNCHANGED <<
        host, idle_until, woke_at, agent, reset_at, pending_reset, later_reset,
        short, start_reason, started_at, reset_backoff, shortage_backoff,
        fail_count, successful_starts, resumes, early_stop, ttl_shortened,
        backoff_violated, inflight_double_start
       >>

Done ==
    /\ now = MAX_T
    /\ ticked
    /\ host \in {"running", "stopped"}
    /\ UNCHANGED vars

Next ==
    \/ TickExtend
    \/ TickStop
    \/ TickStartReset
    \/ TickStartShortage
    \/ TickNoop
    \/ StartComplete
    \/ StartFail
    \/ StopComplete
    \/ BoatIdleExpire
    \/ AgentResume
    \/ AdvanceTime
    \/ Done

NoEarlyStop == ~early_stop
NoTtlShortening == ~ttl_shortened
NoDuplicateWake == successful_starts <= 1 /\ ~backoff_violated /\ ~inflight_double_start
NoStrandedReset == (agent = "waiting" /\ host \in {"stopped", "stopping"}) => pending_reset /= 0
SingleResume == resumes <= 1
TerminalResumed == (now = MAX_T /\ ticked) => (agent = "resumed" /\ resumes = 1)
====
