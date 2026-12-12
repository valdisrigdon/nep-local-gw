#!/command/with-contenv bashio
# shellcheck shell=bash
# Turns the add-on options into nep-gw's environment variables and starts it.
set -e

export PORT=80
export INVERTER_MODEL="$(bashio::config 'inverter_model')"
export RUST_LOG="$(bashio::config 'log_level')"

if bashio::config.true 'forward_upstream'; then
    export FORWARD_UPSTREAM=true
    if bashio::config.has_value 'upstream_url'; then
        export UPSTREAM_URL="$(bashio::config 'upstream_url')"
    fi
fi

# MQTT: explicit options win; otherwise use the broker Home Assistant provides
# (the Mosquitto broker add-on), which also hands us a login for this add-on.
if bashio::config.has_value 'mqtt_host'; then
    export MQTT_HOST="$(bashio::config 'mqtt_host')"
    export MQTT_PORT="$(bashio::config 'mqtt_port' 1883)"
    if bashio::config.has_value 'mqtt_username'; then
        export MQTT_USERNAME="$(bashio::config 'mqtt_username')"
        export MQTT_PASSWORD="$(bashio::config 'mqtt_password' '')"
    fi
    bashio::log.info "Using the MQTT broker from the add-on options: ${MQTT_HOST}:${MQTT_PORT}"
elif bashio::services.available 'mqtt'; then
    if bashio::var.true "$(bashio::services 'mqtt' 'ssl')"; then
        bashio::log.warning "The MQTT service uses TLS, which nep-gw doesn't support; set mqtt_host/mqtt_port to a plain-MQTT listener."
    fi
    export MQTT_HOST="$(bashio::services 'mqtt' 'host')"
    export MQTT_PORT="$(bashio::services 'mqtt' 'port')"
    export MQTT_USERNAME="$(bashio::services 'mqtt' 'username')"
    export MQTT_PASSWORD="$(bashio::services 'mqtt' 'password')"
    bashio::log.info "Using Home Assistant's MQTT broker: ${MQTT_HOST}:${MQTT_PORT}"
else
    bashio::exit.nok "No MQTT broker: install the Mosquitto broker add-on, or set mqtt_host in this add-on's options."
fi

if bashio::var.true "${FORWARD_UPSTREAM:-false}"; then
    bashio::log.info "Model ${INVERTER_MODEL}; relaying uploads to the NEP cloud too"
else
    bashio::log.info "Model ${INVERTER_MODEL}; local only (cloud passthrough off)"
fi

exec /usr/bin/nep-gw
