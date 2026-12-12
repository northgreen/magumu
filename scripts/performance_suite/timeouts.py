"""Deadlines for native probes, scene wrappers and calibrated rounds."""

GRACE = 60  # Startup, validation and process cleanup between nested deadlines.
NATIVE_LIMIT = 7200  # performance_native.py CLI ceiling, in seconds.
SCENE_DEFAULT = 1800 + GRACE
SCENE_LIMIT = NATIVE_LIMIT + GRACE


def scene_budget(scene, override):
    """Use the registry budget unless the operator specifies a scene ceiling."""
    return (
        override
        if override is not None
        else scene.get("timeout_seconds", SCENE_DEFAULT)
    )


def native_budget(scene_seconds):
    """Leave the wrapper time to persist the probe's result after a timeout."""
    grace = min(GRACE, scene_seconds / 10)
    return min(NATIVE_LIMIT, max(1, int(scene_seconds - grace)))


def scenario_budget(args, scenes):
    """A scenario runs its scenes serially under one collector attempt."""
    if args.scenario_timeout is not None:
        return args.scenario_timeout
    override = getattr(args, "scene_timeout", None)
    return sum(scene_budget(scene, override) for scene in scenes) + GRACE


def round_budget(args, scenario_seconds):
    """Each attempt can use the scenario budget and two calibrations."""
    if args.round_timeout is not None:
        return args.round_timeout
    attempt = scenario_seconds + 2 * args.meter_timeout + GRACE
    return (args.retries + 1) * attempt + GRACE
