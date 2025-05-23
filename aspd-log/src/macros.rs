
#[macro_export]
macro_rules! impl_slog {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		impl $crate::LogMsg for $name {
			//TODO(stevenroose) consider not using the struct name but something static
			const LOGID: &'static str = stringify!($name);
			const LEVEL: log::Level = log::Level::$lvl;
			const MSG: &'static str = $msg;
		}
	};
}

#[macro_export]
macro_rules! slog {
	($struct:ident) => {{
		let msg_instance = $crate::$struct { };

		tracing::event!(
			name: stringify!($struct),
			target: $crate::SLOG_TARGET,
			match <$crate::$struct as $crate::LogMsg>::LEVEL {
				log::Level::Error => tracing::Level::ERROR,
				log::Level::Warn => tracing::Level::WARN,
				log::Level::Info => tracing::Level::INFO,
				log::Level::Debug => tracing::Level::DEBUG,
				log::Level::Trace => tracing::Level::TRACE,
			},
			slog_id = <$crate::$struct as $crate::LogMsg>::LOGID,
			module = module_path!(),
			message = %<$crate::$struct as $crate::LogMsg>::MSG,
			slog_data = "{}",
		);
	}};
	($struct:ident, $( $args:tt )*) => {{
		let msg_instance = $crate::$struct { $( $args )* };

		let slog_data = serde_json::to_string(&msg_instance).unwrap();

		const level: tracing::Level = match <$crate::$struct as $crate::LogMsg>::LEVEL {
			log::Level::Error => tracing::Level::ERROR,
			log::Level::Warn => tracing::Level::WARN,
			log::Level::Info => tracing::Level::INFO,
			log::Level::Debug => tracing::Level::DEBUG,
			log::Level::Trace => tracing::Level::TRACE,
		};
		tracing::event!(
			name: stringify!($struct),
			target: $crate::SLOG_TARGET,
			level,
			slog_id = <$crate::$struct as $crate::LogMsg>::LOGID,
			module = module_path!(),
			message = %<$crate::$struct as $crate::LogMsg>::MSG,
			slog_data = %slog_data,
		);
	}};
}