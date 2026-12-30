-- paddock-bridge: polls the paddock agent on 127.0.0.1, runs the resource and console
-- commands it asks for, disconnects the players before the agent stops the server,
-- forwards the console, reports the resources and how long the server's ticks take.
-- server.cfg must ensure it and let it run commands with add_ace.

local RESOURCE = GetCurrentResourceName()
local POLL_MS = 200
local MAX_LINES = 2000

local raw = LoadResourceFile(RESOURCE, 'config.json')
local config = raw and json.decode(raw) or nil
if not config or not config.token or not config.url then
    print('^1[paddock-bridge] config.json is missing or invalid; run `paddock-agent install-bridge` again^0')
    return
end
local SYNC_URL = config.url .. '/bridge/sync'
local HEADERS = {
    ['Content-Type'] = 'application/json',
    ['Authorization'] = 'Bearer ' .. config.token,
}

-- The agent rewrites config.json when its token changes: read it again after a
-- refusal instead of needing a restart of this resource.
local warnedToken = false
local function reloadToken()
    local fresh = LoadResourceFile(RESOURCE, 'config.json')
    local c = fresh and json.decode(fresh) or nil
    if c and c.token and c.url and c.token ~= config.token then
        config = c
        SYNC_URL = c.url .. '/bridge/sync'
        HEADERS['Authorization'] = 'Bearer ' .. c.token
        print('^2[paddock-bridge] new token from config.json^0')
        warnedToken = false
    elseif not warnedToken then
        print('^3[paddock-bridge] the paddock agent refused this token; run `paddock-agent install-bridge` on the PC^0')
        warnedToken = true
    end
end

local lines = {}
local results = {}
local queue = {}

RegisterConsoleListener(function(channel, message)
    -- Never print from here: it would call this listener again.
    if #lines < MAX_LINES then
        lines[#lines + 1] = { c = channel, m = message }
    end
end)

local VERBS = { refresh = true, ensure = true, restart = true, start = true, stop = true }
local SETTLED = { started = true, stopped = true, missing = true, uninitialized = true }

local function waitSettled(name)
    local state = GetResourceState(name)
    for _ = 1, 100 do
        if SETTLED[state] then
            break
        end
        Wait(100)
        state = GetResourceState(name)
    end
    return state
end

local function dropAll(cmd)
    local players = GetPlayers()
    for _, src in ipairs(players) do
        DropPlayer(src, cmd.message or 'Server shutting down')
    end
    return { id = cmd.id, ok = true, state = 'dropped', message = tostring(#players) }
end

local function run(cmd)
    local verb, name = cmd.verb, cmd.resource or ''
    if verb == 'drop_all' then
        return dropAll(cmd)
    end
    if verb == 'exec' then
        ExecuteCommand(cmd.message or '')
        return { id = cmd.id, ok = true, state = 'sent' }
    end
    if not VERBS[verb] then
        return { id = cmd.id, ok = false, state = 'unknown', message = 'command not allowed: ' .. tostring(verb) }
    end
    if verb == 'refresh' then
        ExecuteCommand('refresh')
        return { id = cmd.id, ok = true, state = 'refreshed' }
    end
    if not name:match('^[%w_%-%.]+$') then
        return { id = cmd.id, ok = false, state = 'invalid', message = 'invalid resource name' }
    end
    if name == RESOURCE then
        return { id = cmd.id, ok = false, state = GetResourceState(name), message = 'the bridge does not restart itself' }
    end
    if GetResourceState(name) == 'missing' and verb ~= 'stop' then
        return {
            id = cmd.id, ok = false, state = 'missing',
            message = 'resource not found by FXServer (folder name, fxmanifest.lua?)',
        }
    end
    ExecuteCommand(verb .. ' ' .. name)
    Wait(0)
    local state = waitSettled(name)
    local ok
    if verb == 'stop' then
        ok = state == 'stopped' or state == 'missing'
    else
        ok = state == 'started'
    end
    local message = nil
    if not ok then
        message = 'resource is ' .. state .. ' (see the console)'
    end
    return { id = cmd.id, ok = ok, state = state, message = message }
end

-- Commands run one at a time, in order (refresh before ensure).
CreateThread(function()
    while true do
        local cmd = table.remove(queue, 1)
        if cmd then
            local ok, result = pcall(run, cmd)
            if not ok then
                result = { id = cmd.id, ok = false, state = 'unknown', message = tostring(result) }
            end
            results[#results + 1] = result
        else
            Wait(50)
        end
    end
end)

-- The resources and their state. Sent when something changed, and every few
-- seconds anyway so that a restarted agent gets them again.
local RESOURCES_EVERY_MS = 10000

local function norm(p)
    return ((p or ''):gsub('\\', '/'):gsub('/+', '/'))
end

-- The server's data folder: where this resource sits, minus resources/[paddock]/<name>.
local ROOT = nil
do
    local base = norm(GetResourcePath(RESOURCE))
    local suffix = '/resources/[paddock]/' .. RESOURCE
    if base:sub(-#suffix):lower() == suffix:lower() then
        ROOT = base:sub(1, #base - #suffix)
    end
end

local function relative(path)
    path = norm(path)
    if ROOT and path:sub(1, #ROOT + 1):lower() == (ROOT .. '/'):lower() then
        return path:sub(#ROOT + 2)
    end
    return path
end

local function meta(name, key)
    local v = GetResourceMetadata(name, key, 0)
    if v and v ~= '' then
        return v
    end
    return nil
end

local lastSignature = nil
local lastSentAt = -RESOURCES_EVERY_MS

local lastCheckAt = -1000

local function resourcesDue()
    -- Looked at once a second, not on every poll.
    local now = GetGameTimer()
    if now - lastCheckAt < 1000 then
        return nil
    end
    lastCheckAt = now
    local list, parts = {}, {}
    for i = 0, GetNumResources() - 1 do
        local name = GetResourceByFindIndex(i)
        if name then
            local state = GetResourceState(name)
            local path = relative(GetResourcePath(name))
            list[#list + 1] = { n = name, s = state, p = path, v = meta(name, 'version'), d = meta(name, 'description') }
            parts[#parts + 1] = name .. '=' .. state .. '@' .. path
        end
    end
    local signature = table.concat(parts, ';')
    if signature ~= lastSignature or now - lastSentAt >= RESOURCES_EVERY_MS then
        lastSignature, lastSentAt = signature, now
        return list
    end
    return nil
end

-- Time between two ticks of this resource's scheduler, summed until the next poll.
local tickSum, tickCount, tickMax = 0, 0, 0
CreateThread(function()
    local last = GetGameTimer()
    while true do
        Wait(0)
        local now = GetGameTimer()
        local dt = now - last
        last = now
        tickSum = tickSum + dt
        tickCount = tickCount + 1
        if dt > tickMax then
            tickMax = dt
        end
    end
end)

local inFlight = false
local inFlightSince = 0
CreateThread(function()
    while true do
        -- Safety net in case a request callback never fires.
        if inFlight and GetGameTimer() - inFlightSince > 10000 then
            inFlight = false
        end
        if not inFlight then
            inFlight = true
            inFlightSince = GetGameTimer()
            local sentResults = results
            local ok, resources = pcall(resourcesDue)
            local tick = { s = tickSum, n = tickCount, m = tickMax }
            tickSum, tickCount, tickMax = 0, 0, 0
            local payload = json.encode({
                lines = lines, results = sentResults, resources = ok and resources or nil, tick = tick,
            })
            lines, results = {}, {}
            PerformHttpRequest(SYNC_URL, function(status, body)
                if status == 401 then
                    reloadToken()
                end
                if status ~= 200 then
                    -- Send the resources again next time.
                    lastSignature = nil
                    -- Keep command results for the next attempt; console lines are dropped.
                    for _, r in ipairs(sentResults) do
                        results[#results + 1] = r
                    end
                end
                if status == 200 and body then
                    local reply = json.decode(body)
                    if reply and type(reply.commands) == 'table' then
                        for _, cmd in ipairs(reply.commands) do
                            queue[#queue + 1] = cmd
                        end
                    end
                end
                inFlight = false
            end, 'POST', payload, HEADERS)
        end
        Wait(POLL_MS)
    end
end)

print('^2[paddock-bridge] ready, polling the paddock agent at ' .. config.url .. '^0')
