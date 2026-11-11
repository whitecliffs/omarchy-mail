package org.omarchy.mail.core

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNamingStrategy
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put

/** Receives background events (sync reports, Outbox results) from the core. */
fun interface CoreListener {
    fun onEvent(json: String)
}

class CoreException(message: String) : Exception(message)

/** The shared Rust core (same JSON commands as the Linux and macOS apps). */
object Core {
    init {
        System.loadLibrary("omarchy_mail_ffi")
    }

    @JvmStatic external fun init(home: String, secretKey: ByteArray): String
    @JvmStatic external fun call(request: String): String
    @JvmStatic external fun setListener(listener: CoreListener?)

    @OptIn(ExperimentalSerializationApi::class)
    val json = Json {
        ignoreUnknownKeys = true
        explicitNulls = false
        encodeDefaults = true
        namingStrategy = JsonNamingStrategy.SnakeCase
    }

    /** Runs a command off the main thread and returns its raw result. */
    suspend fun raw(command: String, arguments: JsonObject = JsonObject(emptyMap())): JsonElement =
        withContext(Dispatchers.IO) { rawBlocking(command, arguments) }

    fun rawBlocking(command: String, arguments: JsonObject = JsonObject(emptyMap())): JsonElement {
        val request = JsonObject(arguments + ("command" to kotlinx.serialization.json.JsonPrimitive(command)))
        val response = json.parseToJsonElement(call(request.toString())).jsonObject
        response["error"]?.let { throw CoreException(it.jsonPrimitive.content) }
        return response["ok"] ?: JsonNull
    }

    suspend inline fun <reified T> get(command: String, arguments: JsonObject = JsonObject(emptyMap())): T =
        json.decodeFromJsonElement(raw(command, arguments))

    suspend fun run(command: String, arguments: JsonObject = JsonObject(emptyMap())) {
        raw(command, arguments)
    }
}

/** Small builder for command arguments. */
fun args(builder: kotlinx.serialization.json.JsonObjectBuilder.() -> Unit): JsonObject = buildJsonObject(builder)
