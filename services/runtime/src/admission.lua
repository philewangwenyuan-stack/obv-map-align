-- One atomic admission decision, ordered by insertion. Skip a blocked
-- algorithm so another one can use a smaller remaining budget.
local key, id, op = KEYS[1], ARGV[1], ARGV[2]
local function drop(token)
  redis.call('ZREM', key, token)
  redis.call('DEL', key..':'..token)
end
if op == 'release' then drop(id) return 0 end
local waiting, active, counts = {}, 0, {}
local cpu, mem = tonumber(ARGV[3]), tonumber(ARGV[4])
local function reserve(j)
  active = active + 1
  cpu = cpu - j.cpu
  mem = mem - j.mem
  counts[j.name] = (counts[j.name] or 0) + 1
end
for _, token in ipairs(redis.call('ZRANGE', key, 0, -1)) do
  local data = redis.call('GET',key..':'..token)
  if data then
    local j = cjson.decode(data)
    if j.active then
      if id == token then return 0 end
      reserve(j)
    else
      table.insert(waiting,j)
    end
  else drop(token) end
end
-- A client may have lost the reply after Redis accepted the job.
if op == 'join' and redis.call('EXISTS',key..':'..id) == 0 then
  local j = cjson.decode(ARGV[7])
  table.insert(waiting,j)
  redis.call('ZADD',key,redis.call('INCR',key..':seq'),id)
  redis.call('SET',key..':'..id,ARGV[7],'EX',5)
end
for pos,j in ipairs(waiting) do
  local fits = active < tonumber(ARGV[5]) and j.cpu <= cpu and j.mem <= mem
               and (counts[j.name] or 0) < j.limit
  if j.id == id then
    if fits then
      j.active = true
      redis.call('SET',key..':'..id,cjson.encode(j),'EX',180)
      return 0
    end
    if pos > tonumber(ARGV[6]) then drop(id) return -1 end
    redis.call('EXPIRE',key..':'..id,5)
    return pos
  end
  if fits then reserve(j) end
end
return -2
