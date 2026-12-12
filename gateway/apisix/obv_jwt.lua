-- Loaded once per APISIX worker. Secret material never enters route data or etcd.
local jwt = require("resty.jwt")
local core = require("apisix.core")
local file = assert(io.open("/run/secrets/digital_jwt_key", "rb"))
local secret = file:read("*a"):gsub("[\r\n]+$", "")
file:close()
assert(#secret >= 32 and not secret:find("[\r\n]"), "Invalid HS256 secret file")

local platform = "https://ccnetcore.com"
local subject_field = os.getenv("OBV_JWT_SUBJECT") or ""
local permission = os.getenv("OBV_JWT_PERMISSION") or ""
local name_id = "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/nameidentifier"

local function contains(value, expected)
    if type(value) == "string" then return value == expected end
    if type(value) ~= "table" then return false end
    for _, item in ipairs(value) do
        if item == expected then return true end
    end
    return false
end

local function verify(token)
    local obj = jwt:load_jwt(token)
    if not obj.valid or obj.header.alg ~= "HS256" or obj.header.crit ~= nil then return end
    local claims = obj.payload
    local now = ngx.time()
    if type(claims) ~= "table" or claims.iss ~= platform or not contains(claims.aud, platform)
        or type(claims.exp) ~= "number" or claims.exp <= now or claims.exp == math.huge
        or (claims.nbf ~= nil and (type(claims.nbf) ~= "number" or claims.nbf > now)) then
        return
    end
    if jwt:verify_jwt_obj(secret, obj).verified then return claims end
end

local function authenticate(ctx)
    local auth = core.request.header(ctx, "Authorization")
    if core.request.header(ctx, "X-API-Key") then
        return 401, {error = "Use one authentication method"}
    end
    local token = type(auth) == "string" and auth:match("^[Bb][Ee][Aa][Rr][Ee][Rr] +([%w_-]+%.[%w_-]+%.[%w_-]+)$")
    if not token then return 401, {error = "Bearer token required"} end
    local ok, claims = pcall(verify, token)
    if not ok or not claims then return 401, {error = "Invalid or expired access token"} end
    local id = claims[subject_field]
    if subject_field == "" then
        id = claims.sub
        if id == nil or id == ngx.null then id = claims[name_id] end
        if id == nil or id == ngx.null then id = claims.nameid end
    end
    if type(id) == "number" and id == math.floor(id) and math.abs(id) <= 9007199254740991 then
        id = string.format("%.0f", id)
    end
    if type(id) ~= "string" or #id > 128 or not id:match("^[%w_@.:%-]+$") then
        return 401, {error = "Missing or invalid user identifier"}
    end
    if permission ~= "" and not contains(claims.permissions, permission) then
        return 403, {error = "Algorithm permission required"}
    end
    ctx.var.consumer_name = "jwt:" .. id
    core.request.set_header(ctx, "X-Consumer-Username", ctx.var.consumer_name)
    core.request.set_header(ctx, "X-User-Id", id)
    core.request.set_header(ctx, "X-Tenant-Id", nil)
end

return {authenticate = authenticate}
