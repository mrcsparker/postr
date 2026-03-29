//! Embedded Ruby VM lifecycle and Ruby-side helper calls.

use std::sync::{Mutex, OnceLock};

use magnus::{
    Error as MagnusError, RArray, RHash, RModule, Ruby, Value as RubyValue, value::ReprValue,
};
use pgrx::pg_sys;
use serde_json::Value;

use crate::config::RubySecurityConfig;
use crate::error::PostrError;

const RUBY_BOOTSTRAP: &str = r##"
require "bigdecimal"
require "date"
require "ipaddr"
require "time"
require "rbconfig"
require "rubygems"

module ::Postr
  class Interval
    MICROSECONDS_PER_SECOND = 1_000_000
    MICROSECONDS_PER_MINUTE = 60 * MICROSECONDS_PER_SECOND
    MICROSECONDS_PER_HOUR = 60 * MICROSECONDS_PER_MINUTE

    attr_reader :months, :days, :microseconds

    def initialize(months:, days:, microseconds:)
      @months = Integer(months)
      @days = Integer(days)
      @microseconds = Integer(microseconds)

      signs = [@months, @days, @microseconds].reject(&:zero?).map { |value| value <=> 0 }.uniq
      raise ArgumentError, "interval parts must have matching signs" if signs.length > 1

      freeze
    end

    def zero?
      months.zero? && days.zero? && microseconds.zero?
    end

    def positive?
      months.positive? || days.positive? || microseconds.positive?
    end

    def negative?
      months.negative? || days.negative? || microseconds.negative?
    end

    def to_h
      {
        months: months,
        days: days,
        microseconds: microseconds
      }
    end

    def iso8601
      return "PT0S" if zero?

      sign = negative? ? "-" : ""
      abs_months = months.abs
      abs_days = days.abs
      abs_microseconds = microseconds.abs

      years, remaining_months = abs_months.divmod(12)
      hours, remainder = abs_microseconds.divmod(MICROSECONDS_PER_HOUR)
      minutes, remainder = remainder.divmod(MICROSECONDS_PER_MINUTE)
      seconds, remaining_microseconds = remainder.divmod(MICROSECONDS_PER_SECOND)

      date_parts = []
      date_parts << "#{years}Y" unless years.zero?
      date_parts << "#{remaining_months}M" unless remaining_months.zero?
      date_parts << "#{abs_days}D" unless abs_days.zero?

      time_parts = []
      time_parts << "#{hours}H" unless hours.zero?
      time_parts << "#{minutes}M" unless minutes.zero?
      unless seconds.zero? && remaining_microseconds.zero?
        second_text = seconds.to_s
        unless remaining_microseconds.zero?
          fractional = format("%06d", remaining_microseconds).sub(/0+\z/, "")
          second_text += ".#{fractional}"
        end
        time_parts << "#{second_text}S"
      end

      rendered = +"P"
      rendered << date_parts.join
      rendered << "T#{time_parts.join}" unless time_parts.empty?
      "#{sign}#{rendered}"
    end

    alias to_postgres iso8601
    alias to_s iso8601

    def inspect
      "#<Postr::Interval #{iso8601}>"
    end

    def ==(other)
      other.is_a?(Interval) &&
        months == other.months &&
        days == other.days &&
        microseconds == other.microseconds
    end

    alias eql? ==

    def hash
      [self.class, months, days, microseconds].hash
    end
  end

  class Uuid
    HEX_PATTERN = /\A\h{32}\z/

    attr_reader :text

    def initialize(value)
      @text = self.class.normalize(value)
      freeze
    end

    def self.normalize(value)
      candidate = value.to_s.strip.delete("-")
      raise ArgumentError, "UUID must contain exactly 32 hex digits" unless candidate.match?(HEX_PATTERN)

      "#{candidate[0, 8]}-#{candidate[8, 4]}-#{candidate[12, 4]}-#{candidate[16, 4]}-#{candidate[20, 12]}".downcase
    end

    def to_s
      text
    end

    alias to_str to_s

    def bytes
      [text.delete("-")].pack("H*").bytes.freeze
    end

    def inspect
      "#<Postr::Uuid #{text}>"
    end

    def ==(other)
      case other
      when Uuid
        text == other.text
      else
        other.respond_to?(:to_str) && text == self.class.normalize(other.to_str)
      end
    rescue ArgumentError
      false
    end

    alias eql? ==

    def hash
      [self.class, text].hash
    end
  end

  class Network
    KINDS = %w[inet cidr].freeze

    attr_reader :kind, :address, :prefix

    def initialize(value, kind: "inet")
      @kind = kind.to_s
      raise ArgumentError, "network kind must be inet or cidr" unless KINDS.include?(@kind)

      text = String(value).strip
      address_text, prefix_text = text.split("/", 2)
      @ipaddr = IPAddr.new(address_text)
      @address = @ipaddr.to_s
      @prefix = prefix_text.nil? ? default_prefix : Integer(prefix_text)

      max_prefix = default_prefix
      raise ArgumentError, "network prefix must be between 0 and #{max_prefix}" unless @prefix.between?(0, max_prefix)

      freeze
    end

    def inet?
      kind == "inet"
    end

    def cidr?
      kind == "cidr"
    end

    def ipv4?
      @ipaddr.ipv4?
    end

    def ipv6?
      @ipaddr.ipv6?
    end

    def family
      ipv4? ? "ipv4" : "ipv6"
    end

    def host?
      prefix == default_prefix
    end

    def to_h
      {
        kind: kind,
        family: family,
        address: address,
        prefix: prefix
      }
    end

    def to_postgres
      return address if inet? && host?

      "#{address}/#{prefix}"
    end

    alias to_s to_postgres

    def inspect
      "#<Postr::Network #{to_postgres}>"
    end

    def ==(other)
      other.is_a?(Network) &&
        kind == other.kind &&
        address == other.address &&
        prefix == other.prefix
    end

    alias eql? ==

    def hash
      [self.class, kind, address, prefix].hash
    end

    private

    def default_prefix
      ipv4? ? 32 : 128
    end
  end

  class Range
    attr_reader :lower, :upper, :subtype

    def initialize(lower:, upper:, lower_inclusive:, upper_inclusive:, empty: false, subtype:)
      @lower = lower
      @upper = upper
      @lower_inclusive = !!lower_inclusive
      @upper_inclusive = !!upper_inclusive
      @empty = !!empty
      @subtype = String(subtype)
      freeze
    end

    def empty?
      @empty
    end

    def lower_infinite?
      !empty? && lower.nil?
    end

    def upper_infinite?
      !empty? && upper.nil?
    end

    def lower_inclusive?
      !empty? && @lower_inclusive
    end

    def upper_inclusive?
      !empty? && @upper_inclusive
    end

    def to_h
      {
        lower: lower,
        upper: upper,
        lower_inclusive: lower_inclusive?,
        upper_inclusive: upper_inclusive?,
        lower_infinite: lower_infinite?,
        upper_infinite: upper_infinite?,
        empty: empty?,
        subtype: subtype
      }
    end

    def to_postgres
      return "empty" if empty?

      lower_bracket = lower_inclusive? ? "[" : "("
      upper_bracket = upper_inclusive? ? "]" : ")"
      lower_text = lower.nil? ? "" : PostrRuntime.scalar_text(lower, subtype)
      upper_text = upper.nil? ? "" : PostrRuntime.scalar_text(upper, subtype)

      "#{lower_bracket}#{lower_text},#{upper_text}#{upper_bracket}"
    end

    alias to_s to_postgres

    def inspect
      "#<Postr::Range #{to_postgres}>"
    end

    def ==(other)
      other.is_a?(Range) &&
        lower == other.lower &&
        upper == other.upper &&
        lower_inclusive? == other.lower_inclusive? &&
        upper_inclusive? == other.upper_inclusive? &&
        empty? == other.empty? &&
        subtype == other.subtype
    end

    alias eql? ==

    def hash
      [
        self.class,
        lower,
        upper,
        lower_inclusive?,
        upper_inclusive?,
        empty?,
        subtype
      ].hash
    end
  end

  class Param
    attr_reader :value, :type

    def initialize(value, type)
      @value = value
      @type = String(type)
      raise ArgumentError, "parameter type may not be empty" if @type.empty?

      freeze
    end

    def inspect
      "#<Postr::Param type=#{type.inspect} value=#{value.inspect}>"
    end
  end

  def self.param(value, type)
    Param.new(value, type)
  end

  class << self
    alias arg param
  end
end

module ::PostrRuntime
  DEFAULT_LOAD_PATH = [
    RbConfig::CONFIG["rubylibdir"],
    RbConfig::CONFIG["archdir"]
  ].compact.uniq.freeze
  DEFAULT_ALLOWED_REQUIRES = %w[bigdecimal date ipaddr time rbconfig rubygems].freeze
  LOCAL_NAME = /\A[a-z_]\w*\z/
  CALL_METHOD_PATTERN = /(^|\n)\s*(?:private\s+)?def\s+call\b/
  FEATURE_NAME = /\A[a-zA-Z0-9_\/-]+\z/
  GEM_NAME = /\A[a-zA-Z0-9_-]+\z/
  RESERVED_LOCAL_NAMES = %w[
    __ENCODING__
    __FILE__
    __LINE__
    __postr_args
    __postr_argv
    alias
    and
    args
    argv
    BEGIN
    begin
    break
    case
    class
    def
    defined?
    do
    else
    elsif
    END
    end
    ensure
    false
    for
    if
    in
    module
    next
    nil
    not
    or
    redo
    rescue
    retry
    return
    self
    super
    then
    true
    undef
    unless
    until
    when
    while
    yield
  ].freeze
  CacheEntry = Struct.new(:source, :callable)
  RuntimeConfig = Struct.new(:load_path, :allowed_requires, :gem_home, :allowed_gems)

  @compiled_functions = {}
  @runtime_config = RuntimeConfig.new(DEFAULT_LOAD_PATH, DEFAULT_ALLOWED_REQUIRES, nil, []).freeze
  @require_depth = 0

  module ::Kernel
    unless private_method_defined?(:__postr_original_require__)
      alias_method :__postr_original_require__, :require
      alias_method :__postr_original_load__, :load
      private :__postr_original_require__, :__postr_original_load__
    end
  end

  class TriggerContext
    attr_reader :name,
                :op,
                :when,
                :level,
                :table_name,
                :table_schema,
                :argv,
                :new_row,
                :old_row

    def initialize(name:, op:, timing:, level:, table_name:, table_schema:, argv:, new_row:, old_row:)
      @name = name
      @op = op
      @when = timing
      @level = level
      @table_name = table_name
      @table_schema = table_schema
      @argv = argv.freeze
      @new_row = new_row
      @old_row = old_row
    end

    def row?
      level == "ROW"
    end

    def statement?
      level == "STATEMENT"
    end

    def before?
      self.when == "BEFORE"
    end

    def after?
      self.when == "AFTER"
    end

    def instead_of?
      self.when == "INSTEAD OF"
    end

    def insert?
      op == "INSERT"
    end

    def update?
      op == "UPDATE"
    end

    def delete?
      op == "DELETE"
    end

    def truncate?
      op == "TRUNCATE"
    end
  end

  class FunctionContext
    attr_reader :args, :argv, :trigger

    def initialize(args, argv, trigger = nil)
      @args = args
      @argv = argv || []
      @trigger = trigger
    end

    private

    def require(feature)
      PostrRuntime.require_allowed(self, feature)
    end

    def load(file_name, wrap = false)
      PostrRuntime.load_allowed(self, file_name, wrap)
    end

    def new
      trigger&.new_row
    end

    def old
      trigger&.old_row
    end

    def trigger?
      !trigger.nil?
    end

    def __postr_keyrest_arguments__
      keywords = args.each_pair.each_with_object({}) do |(name, value), buffer|
        buffer[name.to_sym] = value
      end
      __postr_append_trigger_keywords(keywords)
    end

    def __postr_append_trigger_keywords(keywords)
      return keywords unless trigger

      keywords[:trigger] = trigger
      keywords[:new] = self.new
      keywords[:old] = old
      keywords
    end
  end

  def self.build_trigger_context(attributes)
    TriggerContext.new(
      name: attributes.fetch("name"),
      op: attributes.fetch("op"),
      timing: attributes.fetch("when"),
      level: attributes.fetch("level"),
      table_name: attributes.fetch("table_name"),
      table_schema: attributes.fetch("table_schema"),
      argv: Array(attributes.fetch("argv")).freeze,
      new_row: attributes["new"],
      old_row: attributes["old"]
    )
  end

  def self.pg_numeric(text)
    BigDecimal(text)
  end

  def self.pg_date(text)
    Date.iso8601(text)
  end

  def self.pg_timestamp(text)
    Time.iso8601(text)
  rescue ArgumentError
    Time.parse(text)
  end

  def self.pg_time(text)
    Time.iso8601("2000-01-01T#{text}Z")
  rescue ArgumentError
    Time.parse("2000-01-01 #{text} UTC")
  end

  def self.pg_timetz(text)
    Time.iso8601("2000-01-01T#{text}")
  rescue ArgumentError
    Time.parse("2000-01-01 #{text}")
  end

  def self.pg_interval(months, days, microseconds)
    Postr::Interval.new(months: months, days: days, microseconds: microseconds)
  end

  def self.pg_uuid(text)
    Postr::Uuid.new(text)
  end

  def self.pg_network(text, kind)
    Postr::Network.new(text, kind: kind)
  end

  def self.pg_range(lower, upper, lower_inclusive, upper_inclusive, empty, subtype)
    Postr::Range.new(
      lower: lower,
      upper: upper,
      lower_inclusive: lower_inclusive,
      upper_inclusive: upper_inclusive,
      empty: empty,
      subtype: subtype
    )
  end

  def self.scalar_text(value, pg_type = nil)
    return nil if value.nil?

    case value
    when ->(candidate) { candidate.respond_to?(:to_postgres) }
      value.to_postgres
    when Array, Hash
      raise TypeError, "Ruby returned a composite value; use a json/jsonb return type instead"
    when BigDecimal
      value.to_s("F")
    when Symbol
      value.name
    when Time
      case pg_type
      when "date"
        value.strftime("%Y-%m-%d")
      when "time without time zone"
        value.strftime("%H:%M:%S.%6N")
      when "time with time zone"
        value.strftime("%H:%M:%S.%6N %:z")
      when "timestamp without time zone"
        value.strftime("%Y-%m-%d %H:%M:%S.%6N")
      else
        value.iso8601(6)
      end
    when Date, DateTime
      case pg_type
      when "date"
        value.iso8601
      when "time without time zone"
        value.strftime("%H:%M:%S")
      when "time with time zone"
        value.strftime("%H:%M:%S %:z")
      when "timestamp without time zone"
        value.strftime("%Y-%m-%d %H:%M:%S")
      else
        value.iso8601
      end
    else
      value.to_s
    end
  end

  def self.run(source, args, file_name, argv = nil)
    context = binding
    context.local_variable_set(:args, args)
    context.local_variable_set(:argv, argv) unless argv.nil?
    bind_context_locals(context, args)
    install_require_hooks(eval("self", context).singleton_class)

    eval(source, context, file_name, 1)
  end

  def self.run_cached(fn_oid, source, file_name, args, argv = nil, trigger = nil)
    cache_entry = fetch_cache_entry(fn_oid, source, file_name)
    cache_entry.callable.call(args, argv, trigger)
  end

  def self.run_cached_setof(fn_oid, source, file_name, args, argv = nil, trigger = nil)
    cache_entry = fetch_cache_entry(fn_oid, source, file_name)
    yielded_values = []
    result = cache_entry.callable.call(args, argv, trigger) { |value| yielded_values << value }

    return normalize_setof_result(result) if yielded_values.empty?

    unless result.nil?
      raise TypeError,
            "LANGUAGE ruby SETOF functions must either return an iterable object or use yield, not both"
    end

    yielded_values
  end

  def self.fetch_cache_entry(fn_oid, source, file_name)
    cache_key = fn_oid.to_i
    cache_entry = @compiled_functions[cache_key]

    unless cache_entry && cache_entry.source == source
      cache_entry = CacheEntry.new(
        source,
        compile_method_callable(source, file_name)
      )
      @compiled_functions[cache_key] = cache_entry
    end

    cache_entry
  end

  def self.validate_callable(source, file_name)
    compile_method_callable(source, file_name)
    nil
  end

  def self.apply_runtime_config(config)
    extra_load_paths = normalize_load_paths(config["load_paths"])
    allowed_requires = normalize_allowed_requires(config["allowed_requires"])
    gem_home = config["gem_home"]
    gem_home = validate_absolute_directory(gem_home, "postr.gem_home") unless gem_home.nil?
    allowed_gems = normalize_allowed_gems(config["allowed_gems"])

    Gem.use_paths(gem_home, [gem_home]) unless gem_home.nil?

    curated_load_path = DEFAULT_LOAD_PATH.dup
    curated_load_path.concat(extra_load_paths)
    curated_load_path.concat(gem_load_paths(gem_home, allowed_gems)) unless gem_home.nil?
    curated_load_path.uniq!

    @runtime_config = RuntimeConfig.new(
      curated_load_path.freeze,
      (DEFAULT_ALLOWED_REQUIRES + allowed_requires).uniq.freeze,
      gem_home,
      allowed_gems.freeze
    ).freeze

    restore_runtime_state
  end

  def self.restore_runtime_state
    gem_home = @runtime_config.gem_home
    if gem_home.nil?
      Gem.use_paths(nil, [])
    else
      Gem.use_paths(gem_home, [gem_home])
    end

    replace_load_path(@runtime_config.load_path)
    nil
  end

  def self.require_allowed(receiver, feature)
    feature_name = normalize_feature_name(feature, "require")

    if @require_depth.zero? && !@runtime_config.allowed_requires.include?(feature_name)
      raise LoadError,
            "postr blocked require " + feature_name.inspect + "; add it to postr.allowed_requires"
    end

    with_curated_load_path do
      @require_depth += 1
      receiver.__send__(:__postr_original_require__, feature_name)
    ensure
      @require_depth -= 1
    end
  end

  def self.load_allowed(receiver, file_name, wrap = false)
    if @require_depth.zero?
      raise LoadError,
            "postr blocks Kernel.load; use require with postr.allowed_requires and postr.extra_load_paths instead"
    end

    with_curated_load_path do
      receiver.__send__(:__postr_original_load__, file_name, wrap)
    end
  end

  def self.clear_cache
    @compiled_functions.clear
    nil
  end

  def self.compiled_object_id(fn_oid)
    @compiled_functions[fn_oid.to_i]&.callable&.object_id
  end

  def self.bind_context_locals(context, args)
    return unless args.respond_to?(:each_pair)

    args.each_pair do |key, value|
      name = key.to_s
      next unless bindable_local_name?(name)
      context.local_variable_set(name.to_sym, value)
    end
  end

  def self.bindable_local_name?(name)
    LOCAL_NAME.match?(name) && !RESERVED_LOCAL_NAMES.include?(name)
  end

  def self.defines_call_method?(source)
    CALL_METHOD_PATTERN.match?(source)
  end

  def self.normalize_setof_result(result)
    case result
    when nil
      []
    when Array
      result
    when Hash
      raise TypeError,
            "LANGUAGE ruby SETOF functions must return an iterable of rows, not a single Hash; wrap it in an Array or use yield"
    when Enumerator
      result.to_a
    else
      if result.respond_to?(:to_ary)
        coerced = result.to_ary
        return coerced unless coerced.nil?
      end

      if result.respond_to?(:each)
        collected = []
        result.each { |value| collected << value }
        return collected
      end

      raise TypeError,
            "LANGUAGE ruby SETOF functions must return an iterable object or use yield"
    end
  end

  def self.compile_method_callable(source, file_name)
    unless defines_call_method?(source)
      raise NameError, "LANGUAGE ruby expected `def call(...)` on the function body"
    end

    function_class = Class.new(FunctionContext)
    install_require_hooks(function_class.singleton_class)
    function_class.class_eval(source, file_name, 1)
    unless function_class.instance_methods(false).include?(:call) ||
           function_class.private_instance_methods(false).include?(:call) ||
           function_class.protected_instance_methods(false).include?(:call)
      raise NameError, "LANGUAGE ruby expected `def call(...)` on the function body"
    end

    call_parameters = function_class.instance_method(:call).parameters
    function_class.singleton_class.class_eval(
      build_cached_dispatcher_source(call_parameters),
      file_name,
      1
    )

    ->(__postr_args, __postr_argv, __postr_trigger, &__postr_block) do
      function_class.__send__(
        :__postr_cached_dispatch__,
        __postr_args,
        __postr_argv,
        __postr_trigger,
        &__postr_block
      )
    end
  end

  def self.build_cached_dispatcher_source(call_parameters)
    positional_arguments = build_positional_dispatch_arguments(call_parameters)

    if call_parameters.any? { |kind, _name| kind == :keyrest }
      return render_cached_dispatcher_source(
        positional_arguments + ["**__postr_context.__send__(:__postr_keyrest_arguments__)"]
      )
    end

    fixed_keywords = build_fixed_keyword_dispatch_arguments(call_parameters)
    trigger_keywords = build_trigger_keyword_dispatch_arguments(call_parameters)

    render_cached_dispatcher_source(
      positional_arguments + fixed_keywords,
      trigger_arguments: positional_arguments + fixed_keywords + trigger_keywords
    )
  end

  def self.render_cached_dispatcher_source(arguments, trigger_arguments: arguments)
    standard_call = cached_dispatch_call_expression(arguments)

    if arguments == trigger_arguments
      <<~RUBY
        def __postr_cached_dispatch__(__postr_args, __postr_argv, __postr_trigger, &__postr_block)
          __postr_context = new(__postr_args, __postr_argv, __postr_trigger)
          #{standard_call}
        end
      RUBY
    else
      trigger_call = cached_dispatch_call_expression(trigger_arguments)
      <<~RUBY
        def __postr_cached_dispatch__(__postr_args, __postr_argv, __postr_trigger, &__postr_block)
          __postr_context = new(__postr_args, __postr_argv, __postr_trigger)
          if __postr_context.__send__(:trigger?)
            #{trigger_call}
          else
            #{standard_call}
          end
        end
      RUBY
    end
  end

  def self.cached_dispatch_call_expression(arguments)
    if arguments.empty?
      "__postr_context.__send__(:call, &__postr_block)"
    else
      "__postr_context.__send__(:call, #{arguments.join(", ")}, &__postr_block)"
    end
  end

  def self.build_positional_dispatch_arguments(call_parameters)
    return ["*__postr_context.argv"] if call_parameters.any? { |kind, _name| kind == :rest }

    call_parameters.each_with_object([]) do |(kind, _name), buffer|
      next unless kind == :req || kind == :opt

      buffer << "__postr_context.argv[#{buffer.length}]"
    end
  end

  def self.build_fixed_keyword_dispatch_arguments(call_parameters)
    call_parameters.each_with_object([]) do |(kind, name), buffer|
      next unless kind == :key || kind == :keyreq
      next if trigger_keyword_parameter?(name)

      buffer << "#{name}: __postr_context.args[#{name.to_s.inspect}]"
    end
  end

  def self.build_trigger_keyword_dispatch_arguments(call_parameters)
    call_parameters.each_with_object([]) do |(kind, name), buffer|
      next unless kind == :key || kind == :keyreq

      case name
      when :trigger
        buffer << "trigger: __postr_context.trigger"
      when :new
        buffer << "new: __postr_context.__send__(:new)"
      when :old
        buffer << "old: __postr_context.__send__(:old)"
      end
    end
  end

  def self.trigger_keyword_parameter?(name)
    name == :trigger || name == :new || name == :old
  end

  def self.install_require_hooks(target)
    target.send(:define_method, :require) do |feature|
      PostrRuntime.require_allowed(self, feature)
    end
    target.send(:define_method, :load) do |file_name, wrap = false|
      PostrRuntime.load_allowed(self, file_name, wrap)
    end
    target.send(:private, :require, :load)
    nil
  end

  def self.with_curated_load_path
    previous_load_path = $LOAD_PATH.dup
    replace_load_path(@runtime_config.load_path)
    yield
  ensure
    replace_load_path(previous_load_path)
  end

  def self.replace_load_path(paths)
    $LOAD_PATH.replace(paths)
  end

  def self.normalize_load_paths(values)
    Array(values).map { |path| validate_absolute_directory(path.to_s, "postr.extra_load_paths") }.uniq
  end

  def self.normalize_allowed_requires(values)
    Array(values).map { |feature| normalize_feature_name(feature, "postr.allowed_requires") }.uniq
  end

  def self.normalize_allowed_gems(values)
    Array(values).map { |gem_name| normalize_gem_name(gem_name) }.uniq
  end

  def self.validate_absolute_directory(path, label)
    candidate = path.to_s
    expanded = File.expand_path(candidate)
    unless candidate == expanded && File.directory?(expanded)
      raise ArgumentError,
            label + " entries must be existing absolute directories: " + path.inspect
    end

    expanded
  end

  def self.normalize_feature_name(feature, label)
    candidate = feature.to_s.strip
    if candidate.empty? ||
       candidate.start_with?("/") ||
       candidate.end_with?(".rb", ".so") ||
       candidate.include?("//") ||
       candidate.split("/").any? { |segment| segment.empty? || segment == "." || segment == ".." } ||
       !candidate.match?(FEATURE_NAME)
      raise LoadError,
            label + " entries must be logical require names without traversal or extensions: " + feature.inspect
    end

    candidate
  end

  def self.normalize_gem_name(gem_name)
    candidate = gem_name.to_s.strip
    if candidate.empty? || candidate.start_with?("-") || candidate.include?("/") || !candidate.match?(GEM_NAME)
      raise LoadError,
            "postr.allowed_gems entries must be bare gem names: " + gem_name.inspect
    end

    candidate
  end

  def self.gem_load_paths(gem_home, allowed_gems)
    return [] if allowed_gems.empty?

    specs = Gem::Specification
      .select { |spec| allowed_gems.include?(spec.name) && spec.full_gem_path.start_with?(File.join(gem_home, "gems")) }
    resolved_gems = specs.map(&:name).uniq
    missing = allowed_gems - resolved_gems
    unless missing.empty?
      raise LoadError,
            "postr could not find allowed gems in " + gem_home.inspect + ": " + missing.join(", ")
    end

    specs
      .flat_map do |spec|
        spec.require_paths.map { |require_path| File.join(spec.full_gem_path, require_path) }
      end
      .select { |path| File.directory?(path) }
      .uniq
  end

  private_class_method :bind_context_locals,
                       :bindable_local_name?,
                       :gem_load_paths,
                       :compile_method_callable,
                       :defines_call_method?,
                       :fetch_cache_entry,
                       :install_require_hooks,
                       :normalize_setof_result,
                       :normalize_allowed_gems,
                       :normalize_allowed_requires,
                       :normalize_feature_name,
                       :normalize_gem_name,
                       :normalize_load_paths,
                       :replace_load_path,
                       :validate_absolute_directory,
                       :with_curated_load_path
end
"##;

static RUBY_INITIALIZED: OnceLock<Result<(), String>> = OnceLock::new();
static RUBY_BOOTSTRAPPED: OnceLock<Result<(), String>> = OnceLock::new();
static APPLIED_SECURITY_CONFIG: Mutex<Option<RubySecurityConfig>> = Mutex::new(None);
#[cfg(test)]
static SECURITY_CONFIG_APPLICATION_COUNT: Mutex<usize> = Mutex::new(0);

/// Backend-local access to the embedded Ruby VM.
pub(crate) struct RubyRuntime<'a> {
    ruby: &'a Ruby,
    module: RModule,
}

/// The Ruby values needed to invoke a cached native callable.
#[derive(Clone, Copy)]
pub(crate) struct NativeCallContext {
    args: RHash,
    argv: RArray,
    trigger: Option<RubyValue>,
}

impl NativeCallContext {
    /// Build a standard function-call context without trigger metadata.
    pub(crate) const fn new(named_args: RHash, ordered_args: RArray) -> Self {
        Self {
            args: named_args,
            argv: ordered_args,
            trigger: None,
        }
    }

    /// Build a trigger-call context with Ruby trigger metadata.
    pub(crate) const fn with_trigger(
        named_args: RHash,
        ordered_args: RArray,
        trigger: RubyValue,
    ) -> Self {
        Self {
            args: named_args,
            argv: ordered_args,
            trigger: Some(trigger),
        }
    }
}

impl RubyRuntime<'_> {
    /// Borrow the runtime wrapper for the current Ruby handle after bootstrap.
    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "unit tests exclude the backend-only Postr prelude"
        )
    )]
    pub(crate) fn from_current(ruby: &Ruby) -> Result<RubyRuntime<'_>, PostrError> {
        Ok(RubyRuntime {
            ruby,
            module: ruby_runtime_module(ruby)?,
        })
    }

    /// Borrow the current Ruby handle.
    pub(crate) const fn ruby(&self) -> &Ruby {
        self.ruby
    }

    /// Run inline Ruby source and ignore the return value.
    pub(crate) fn run_inline(&self, source: &str, function_name: &str) -> Result<(), PostrError> {
        let empty_arguments = self.ruby.hash_new();
        let empty_argv = self.ruby.ary_new();
        let _ = self.run_value(
            source,
            function_name,
            empty_arguments.as_value(),
            Some(empty_argv.as_value()),
        )?;
        Ok(())
    }

    /// Run cached Ruby source using already-materialized Ruby `args` / `argv` values.
    pub(crate) fn run_native_cached(
        &self,
        function_oid: pg_sys::Oid,
        source: &str,
        function_name: &str,
        call_context: NativeCallContext,
    ) -> Result<RubyValue, PostrError> {
        let trigger = call_context
            .trigger
            .unwrap_or_else(|| self.ruby.qnil().as_value());

        self.module
            .funcall(
                "run_cached",
                (
                    u64::from(u32::from(function_oid)),
                    source,
                    function_name,
                    call_context.args,
                    call_context.argv,
                    trigger,
                ),
            )
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Run cached Ruby source for a `SETOF` function and collect all yielded or returned rows.
    pub(crate) fn run_native_setof_cached(
        &self,
        function_oid: pg_sys::Oid,
        source: &str,
        function_name: &str,
        call_context: NativeCallContext,
    ) -> Result<RArray, PostrError> {
        let trigger = call_context
            .trigger
            .unwrap_or_else(|| self.ruby.qnil().as_value());

        self.module
            .funcall(
                "run_cached_setof",
                (
                    u64::from(u32::from(function_oid)),
                    source,
                    function_name,
                    call_context.args,
                    call_context.argv,
                    trigger,
                ),
            )
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build the Ruby trigger-context helper object from a metadata hash.
    pub(crate) fn build_trigger_context(&self, attributes: RHash) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("build_trigger_context", (attributes,))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Validate native `LANGUAGE ruby` source by compiling its required `def call(...)` body.
    pub(crate) fn validate_native_callable(
        &self,
        source: &str,
        function_name: &str,
    ) -> Result<(), PostrError> {
        self.module
            .funcall::<_, _, RubyValue>("validate_callable", (source, function_name))
            .map(|_| ())
            .map_err(|error| PostrError::InvalidInput(format_ruby_validation_error(&error)))
    }

    /// Apply the current PostgreSQL-backed Ruby security policy.
    pub(crate) fn apply_security_config(
        &self,
        config: &RubySecurityConfig,
    ) -> Result<(), PostrError> {
        if Self::security_config_is_current(config)? {
            return self
                .module
                .funcall::<_, _, RubyValue>("restore_runtime_state", ())
                .map(|_| ())
                .map_err(|error| {
                    PostrError::RubyRuntime(format!(
                        "failed to restore postr Ruby runtime policy: {}",
                        format_ruby_error(&error)
                    ))
                });
        }

        let ruby_extra_load_paths = self.ruby.ary_new();
        for path in &config.extra_load_paths {
            ruby_extra_load_paths
                .push(path.as_str())
                .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
        }

        let ruby_allowed_requires = self.ruby.ary_new();
        for feature in &config.allowed_requires {
            ruby_allowed_requires
                .push(feature.as_str())
                .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
        }

        let ruby_allowed_gems = self.ruby.ary_new();
        for gem_name in &config.allowed_gems {
            ruby_allowed_gems
                .push(gem_name.as_str())
                .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
        }

        let ruby_config = self.ruby.hash_new();
        ruby_config
            .aset("load_paths", ruby_extra_load_paths)
            .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
        ruby_config
            .aset("allowed_requires", ruby_allowed_requires)
            .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
        ruby_config
            .aset("allowed_gems", ruby_allowed_gems)
            .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;

        match &config.gem_home {
            Some(gem_home) => ruby_config
                .aset("gem_home", gem_home.as_str())
                .map_err(|error| PostrError::RubyRuntime(error.to_string()))?,
            None => ruby_config
                .aset("gem_home", self.ruby.qnil())
                .map_err(|error| PostrError::RubyRuntime(error.to_string()))?,
        }

        self.module
            .funcall::<_, _, RubyValue>("apply_runtime_config", (ruby_config,))
            .map(|_| ())
            .map_err(|error| PostrError::InvalidInput(format_ruby_validation_error(&error)))?;
        Self::cache_security_config(config)?;
        #[cfg(test)]
        Self::note_security_config_application()?;
        Ok(())
    }

    /// Deserialize a Ruby value into JSON-compatible Rust data.
    pub(crate) fn deserialize_json(&self, value: RubyValue) -> Result<Value, PostrError> {
        serde_magnus::deserialize(self.ruby, value)
            .map_err(|error| PostrError::RubyExecution(error.to_string()))
    }

    /// Serialize JSON-compatible Rust data into a Ruby value.
    pub(crate) fn serialize_json(&self, value: &Value) -> Result<RubyValue, PostrError> {
        serde_magnus::serialize(self.ruby, value)
            .map_err(|error| PostrError::RubyExecution(error.to_string()))
    }

    /// Build a Ruby `BigDecimal`.
    pub(crate) fn build_numeric(&self, text: &str) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_numeric", (text,))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Date`.
    pub(crate) fn build_date(&self, text: &str) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_date", (text,))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Time`.
    pub(crate) fn build_timestamp(&self, text: &str) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_timestamp", (text,))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Time` that represents a `PostgreSQL` `time`.
    pub(crate) fn build_time(&self, text: &str) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_time", (text,))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Time` that represents a `PostgreSQL` `timetz`.
    pub(crate) fn build_time_with_timezone(&self, text: &str) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_timetz", (text,))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Postr::Interval`.
    pub(crate) fn build_interval(
        &self,
        months: i32,
        days: i32,
        microseconds: i64,
    ) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_interval", (months, days, microseconds))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Postr::Uuid`.
    pub(crate) fn build_uuid(&self, text: &str) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_uuid", (text,))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Postr::Network`.
    pub(crate) fn build_network(&self, text: &str, kind: &str) -> Result<RubyValue, PostrError> {
        self.module
            .funcall("pg_network", (text, kind))
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Build a Ruby `Postr::Range`.
    pub(crate) fn build_range(
        &self,
        lower: RubyValue,
        upper: RubyValue,
        lower_inclusive: bool,
        upper_inclusive: bool,
        empty: bool,
        subtype: &str,
    ) -> Result<RubyValue, PostrError> {
        self.module
            .funcall(
                "pg_range",
                (
                    lower,
                    upper,
                    lower_inclusive,
                    upper_inclusive,
                    empty,
                    subtype,
                ),
            )
            .map_err(|error| ruby_execution_error(&error))
    }

    /// Convert a Ruby scalar-like value into the text `PostgreSQL` should parse.
    pub(crate) fn scalar_text(
        &self,
        value: RubyValue,
        pg_type: &str,
    ) -> Result<Option<String>, PostrError> {
        self.module
            .funcall("scalar_text", (value, pg_type))
            .map_err(|error| ruby_execution_error(&error))
    }

    fn run_value(
        &self,
        source: &str,
        function_name: &str,
        named_arguments: RubyValue,
        ordered_arguments: Option<RubyValue>,
    ) -> Result<RubyValue, PostrError> {
        self.module
            .funcall(
                "run",
                (source, named_arguments, function_name, ordered_arguments),
            )
            .map_err(|error| ruby_execution_error(&error))
    }

    #[cfg(test)]
    fn clear_cache(&self) -> Result<(), PostrError> {
        self.module
            .funcall::<_, _, RubyValue>("clear_cache", ())
            .map(|_| ())
            .map_err(|error| ruby_execution_error(&error))
    }

    #[cfg(test)]
    fn clear_security_config_cache() -> Result<(), PostrError> {
        Self::reset_security_config_cache()?;
        let mut count = SECURITY_CONFIG_APPLICATION_COUNT.lock().map_err(|_| {
            PostrError::RubyRuntime("security config application count lock poisoned".into())
        })?;
        *count = 0;
        drop(count);
        Ok(())
    }

    #[cfg(test)]
    fn security_config_application_count() -> Result<usize, PostrError> {
        SECURITY_CONFIG_APPLICATION_COUNT
            .lock()
            .map(|count| *count)
            .map_err(|_| {
                PostrError::RubyRuntime("security config application count lock poisoned".into())
            })
    }

    #[cfg(test)]
    fn compiled_object_id(&self, function_oid: pg_sys::Oid) -> Result<Option<u64>, PostrError> {
        self.module
            .funcall("compiled_object_id", (u64::from(u32::from(function_oid)),))
            .map_err(|error| ruby_execution_error(&error))
    }

    fn security_config_is_current(config: &RubySecurityConfig) -> Result<bool, PostrError> {
        APPLIED_SECURITY_CONFIG
            .lock()
            .map(|cached| cached.as_ref().is_some_and(|current| current == config))
            .map_err(|_| PostrError::RubyRuntime("security config cache lock poisoned".into()))
    }

    fn cache_security_config(config: &RubySecurityConfig) -> Result<(), PostrError> {
        let mut cached = APPLIED_SECURITY_CONFIG
            .lock()
            .map_err(|_| PostrError::RubyRuntime("security config cache lock poisoned".into()))?;
        *cached = Some(config.clone());
        drop(cached);
        Ok(())
    }

    #[cfg(test)]
    fn note_security_config_application() -> Result<(), PostrError> {
        let mut count = SECURITY_CONFIG_APPLICATION_COUNT.lock().map_err(|_| {
            PostrError::RubyRuntime("security config application count lock poisoned".into())
        })?;
        *count += 1;
        drop(count);
        Ok(())
    }

    #[cfg(test)]
    fn reset_security_config_cache() -> Result<(), PostrError> {
        let mut cached = APPLIED_SECURITY_CONFIG
            .lock()
            .map_err(|_| PostrError::RubyRuntime("security config cache lock poisoned".into()))?;
        *cached = None;
        drop(cached);
        Ok(())
    }
}

/// Run work with an initialized Ruby runtime.
pub(crate) fn with_ruby<T>(
    f: impl FnOnce(RubyRuntime<'_>) -> Result<T, PostrError>,
) -> Result<T, PostrError> {
    match RUBY_INITIALIZED.get_or_init(|| {
        init_ruby();
        Ok(())
    }) {
        Ok(()) => {}
        Err(message) => return Err(runtime_phase_error("initialize embedded Ruby", message)),
    }

    let ruby = Ruby::get()
        .map_err(|error| runtime_phase_error("access embedded Ruby", error.to_string()))?;
    match RUBY_BOOTSTRAPPED.get_or_init(|| bootstrap_ruby(&ruby).map_err(|error| error.to_string()))
    {
        Ok(()) => {}
        Err(message) => return Err(runtime_phase_error("bootstrap embedded Ruby", message)),
    }

    let module = ruby_runtime_module(&ruby)?;
    let runtime = RubyRuntime {
        ruby: &ruby,
        module,
    };
    let config = RubySecurityConfig::from_gucs()?;
    runtime
        .apply_security_config(&config)
        .map_err(|error| runtime_phase_error("apply postr Ruby runtime policy", error))?;
    f(runtime)
}

fn init_ruby() {
    // SAFETY: Ruby must be initialized once per backend process before use.
    let ruby_cleanup = unsafe { magnus::embed::init() };

    // Ruby must stay initialized for the full backend lifetime, so we intentionally
    // leak the cleanup guard after one successful init.
    let _cleanup = Box::leak(Box::new(ruby_cleanup));
}

fn bootstrap_ruby(ruby: &Ruby) -> Result<(), PostrError> {
    ruby.eval::<RubyValue>(RUBY_BOOTSTRAP)
        .map_err(|error| ruby_execution_error(&error))?;
    #[cfg(not(test))]
    crate::postr_prelude::define(ruby)?;
    Ok(())
}

fn ruby_runtime_module(ruby: &Ruby) -> Result<RModule, PostrError> {
    ruby.eval("::PostrRuntime")
        .map_err(|error| runtime_phase_error("load PostrRuntime", format_ruby_error(&error)))
}

fn runtime_phase_error(phase: &str, error: impl std::fmt::Display) -> PostrError {
    PostrError::RubyRuntime(format!("failed to {phase}: {error}"))
}

fn ruby_execution_error(error: &MagnusError) -> PostrError {
    PostrError::RubyExecution(format_ruby_error(error))
}

fn format_ruby_validation_error(error: &MagnusError) -> String {
    if let Some(exception) = error.value()
        && let Ok(message) = exception.funcall::<_, _, String>("message", ())
    {
        return message;
    }

    error.to_string()
}

fn format_ruby_error(error: &MagnusError) -> String {
    if let Some(exception) = error.value()
        && let Some(message) = format_ruby_exception(exception)
    {
        return message;
    }

    error.to_string()
}

fn format_ruby_exception(exception: RubyValue) -> Option<String> {
    let class_name = exception
        .funcall::<_, _, RubyValue>("class", ())
        .ok()?
        .funcall::<_, _, String>("name", ())
        .ok()?;
    let message = exception
        .funcall::<_, _, String>("message", ())
        .ok()?
        .trim()
        .to_owned();
    let backtrace = exception
        .funcall::<_, _, RubyValue>("backtrace", ())
        .ok()
        .and_then(RArray::from_value)
        .map(filtered_ruby_backtrace)
        .unwrap_or_default();

    let mut rendered = format!("{class_name}: {message}");
    for line in backtrace {
        rendered.push_str("\n\tfrom ");
        rendered.push_str(line.as_str());
    }

    Some(rendered)
}

fn filtered_ruby_backtrace(backtrace: RArray) -> Vec<String> {
    let mut lines = Vec::new();

    for index in 0..backtrace.len() {
        let Ok(line) = backtrace.entry::<String>(index.cast_signed()) else {
            continue;
        };
        if ruby_backtrace_line_is_internal(line.as_str()) {
            continue;
        }

        lines.push(line);
    }

    lines
}

fn ruby_backtrace_line_is_internal(line: &str) -> bool {
    line.starts_with("eval:")
        || line.contains("__postr_dispatch_call__")
        || line.contains("__postr_cached_dispatch__")
        || line.contains("PostrRuntime.run_cached")
        || line.contains("PostrRuntime.run_cached_setof")
        || line.contains("block in PostrRuntime.compile_method_callable")
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, OnceLock};

    use magnus::value::ReprValue;

    use super::*;

    fn with_test_runtime<T>(
        f: impl FnOnce(&RubyRuntime<'_>) -> Result<T, PostrError>,
    ) -> Result<T, PostrError> {
        static RUBY_TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

        let _guard = RUBY_TEST_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .expect("ruby test lock should not be poisoned");

        with_ruby(|runtime| {
            runtime.clear_cache()?;
            RubyRuntime::clear_security_config_cache()?;
            let result = f(&runtime)?;
            runtime.clear_cache()?;
            RubyRuntime::clear_security_config_cache()?;
            Ok(result)
        })
    }

    fn ruby_args(runtime: &RubyRuntime<'_>, pairs: &[(&str, &str)]) -> RHash {
        let args = runtime.ruby().hash_new();
        for (key, value) in pairs {
            args.aset(*key, *value)
                .expect("ruby args should accept string keys");
        }
        args
    }

    fn ruby_argv(runtime: &RubyRuntime<'_>, values: &[&str]) -> RArray {
        let argv = runtime.ruby().ary_new();
        for value in values {
            argv.push(*value)
                .expect("ruby argv should accept string values");
        }
        argv
    }

    fn ruby_string(value: RubyValue) -> String {
        value
            .funcall("to_s", ())
            .expect("ruby value should stringify")
    }

    fn ruby_trigger_context(runtime: &RubyRuntime<'_>) -> RubyValue {
        let attributes = runtime.ruby().hash_new();
        let trigger_argv = ruby_argv(runtime, &["suffix"]);
        let new_row = ruby_args(runtime, &[("name", "Ada")]);
        let old_row = ruby_args(runtime, &[("name", "Grace")]);

        for (key, value) in [
            ("name", runtime.ruby().into_value("people_update")),
            ("op", runtime.ruby().into_value("UPDATE")),
            ("when", runtime.ruby().into_value("BEFORE")),
            ("level", runtime.ruby().into_value("ROW")),
            ("table_name", runtime.ruby().into_value("people")),
            ("table_schema", runtime.ruby().into_value("public")),
            ("argv", trigger_argv.as_value()),
            ("new", new_row.as_value()),
            ("old", old_row.as_value()),
        ] {
            attributes
                .aset(key, value)
                .expect("trigger context attributes should accept hash values");
        }

        runtime
            .build_trigger_context(attributes)
            .expect("trigger context should build")
    }

    fn assertion_error(message: impl Into<String>) -> PostrError {
        PostrError::RubyRuntime(message.into())
    }

    fn ensure_eq<T>(left: &T, right: &T, label: &str) -> Result<(), PostrError>
    where
        T: PartialEq + std::fmt::Debug,
    {
        if left == right {
            Ok(())
        } else {
            Err(assertion_error(format!(
                "{label} mismatch: left={left:?}, right={right:?}"
            )))
        }
    }

    fn ensure_ne<T>(left: &T, right: &T, label: &str) -> Result<(), PostrError>
    where
        T: PartialEq + std::fmt::Debug,
    {
        if left == right {
            Err(assertion_error(format!(
                "{label} unexpectedly matched: value={left:?}"
            )))
        } else {
            Ok(())
        }
    }

    fn assert_cached_compilation(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let reuse_one = runtime.run_native_cached(
            42.into(),
            "def call(name:) = name.upcase",
            "public.cached_name",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;
        let compiled_one = runtime
            .compiled_object_id(42.into())?
            .expect("compiled callable should be cached");

        let reuse_two = runtime.run_native_cached(
            42.into(),
            "def call(name:) = name.upcase",
            "public.cached_name",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Bob")]),
                ruby_argv(runtime, &["Bob"]),
            ),
        )?;
        let compiled_two = runtime
            .compiled_object_id(42.into())?
            .expect("compiled callable should still be cached");

        let replaced_one = runtime.run_native_cached(
            43.into(),
            "def call(name:) = name.upcase",
            "public.cached_name",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;
        let replaced_compiled_one = runtime
            .compiled_object_id(43.into())?
            .expect("compiled callable should be cached");

        let replaced_two = runtime.run_native_cached(
            43.into(),
            "def call(name:) = name.reverse",
            "public.cached_name",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;
        let replaced_compiled_two = runtime
            .compiled_object_id(43.into())?
            .expect("recompiled callable should be cached");

        let keyword_result = runtime.run_native_cached(
            44.into(),
            r#"def call(**kwargs) = args["class"].upcase"#,
            "public.keyword_arg",
            NativeCallContext::new(
                ruby_args(runtime, &[("class", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;

        ensure_eq(
            &ruby_string(reuse_one),
            &String::from("ADA"),
            "cached uppercase result one",
        )?;
        ensure_eq(
            &ruby_string(reuse_two),
            &String::from("BOB"),
            "cached uppercase result two",
        )?;
        ensure_eq(&compiled_one, &compiled_two, "cached callable reuse")?;

        ensure_eq(
            &ruby_string(replaced_one),
            &String::from("ADA"),
            "replacement first result",
        )?;
        ensure_eq(
            &ruby_string(replaced_two),
            &String::from("adA"),
            "replacement second result",
        )?;
        ensure_ne(
            &replaced_compiled_one,
            &replaced_compiled_two,
            "replacement cache invalidation",
        )?;

        ensure_eq(
            &ruby_string(keyword_result),
            &String::from("ADA"),
            "keyword dispatch result",
        )?;
        assert_keyword_rename_cache_reuse(runtime)?;
        Ok(())
    }

    fn assert_keyword_rename_cache_reuse(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let renamed_one = runtime.run_native_cached(
            45.into(),
            r"def call(**kwargs) = kwargs.keys.first.to_s",
            "public.keyword_rename",
            NativeCallContext::new(
                ruby_args(runtime, &[("first_name", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;
        let renamed_compiled_one = runtime
            .compiled_object_id(45.into())?
            .expect("renamed callable should be cached");
        let renamed_two = runtime.run_native_cached(
            45.into(),
            r"def call(**kwargs) = kwargs.keys.first.to_s",
            "public.keyword_rename",
            NativeCallContext::new(
                ruby_args(runtime, &[("given_name", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;
        let renamed_compiled_two = runtime
            .compiled_object_id(45.into())?
            .expect("renamed callable should stay cached");

        ensure_eq(
            &ruby_string(renamed_one),
            &String::from("first_name"),
            "keyword rename first result",
        )?;
        ensure_eq(
            &ruby_string(renamed_two),
            &String::from("given_name"),
            "keyword rename second result",
        )?;
        ensure_eq(
            &renamed_compiled_one,
            &renamed_compiled_two,
            "keyword rename cache reuse",
        )
    }

    fn assert_structured_call_helpers(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let structured_result = runtime.run_native_cached(
            46.into(),
            r##"
              PREFIX = "hello".freeze

              def decorate(message, excited:)
                excited ? "#{message}!" : message
              end

              def call(name:, excited:)
                decorate("#{PREFIX} #{name} via #{args["name"]}/#{argv[0]}", excited: excited)
              end
            "##,
            "public.structured_name",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Ada"), ("excited", "true")]),
                ruby_argv(runtime, &["Ada", "true"]),
            ),
        )?;

        ensure_eq(
            &ruby_string(structured_result),
            &String::from("hello Ada via Ada/Ada!"),
            "structured call helper result",
        )?;
        Ok(())
    }

    fn assert_nested_module_helpers(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let module_result = runtime.run_native_cached(
            47.into(),
            r##"
              module Formatting
                SUFFIX = "!".freeze

                def self.decorate(name)
                  "#{name.reverse}#{SUFFIX}"
                end
              end

              def call(name:)
                Formatting.decorate(name)
              end
            "##,
            "postr://function/public.module_helper#46",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;

        ensure_eq(
            &ruby_string(module_result),
            &String::from("adA!"),
            "nested module helper result",
        )?;
        Ok(())
    }

    fn assert_mixed_dispatch(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let mixed_dispatch_result = runtime.run_native_cached(
            48.into(),
            r##"
              def call(name, excited:)
                "#{name}-#{excited}-#{args["excited"]}-#{argv[1]}"
              end
            "##,
            "public.mixed_dispatch",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Ada"), ("excited", "true")]),
                ruby_argv(runtime, &["Ada", "true"]),
            ),
        )?;

        ensure_eq(
            &ruby_string(mixed_dispatch_result),
            &String::from("Ada-true-true-true"),
            "mixed positional and keyword dispatch result",
        )?;
        Ok(())
    }

    fn assert_trigger_dispatch(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let trigger_result = runtime.run_native_cached(
            49.into(),
            r##"
              def call(trigger:, new:, old:)
                "#{trigger.name}-#{trigger.before?}-#{trigger.update?}-#{new["name"]}-#{old["name"]}-#{argv[0]}"
              end
            "##,
            "public.people_update",
            NativeCallContext::with_trigger(
                runtime.ruby().hash_new(),
                ruby_argv(runtime, &["suffix"]),
                ruby_trigger_context(runtime),
            ),
        )?;

        ensure_eq(
            &ruby_string(trigger_result),
            &String::from("people_update-true-true-Ada-Grace-suffix"),
            "trigger dispatch result",
        )?;
        Ok(())
    }

    fn assert_trigger_keyword_defaults(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let non_trigger_result = runtime.run_native_cached(
            53.into(),
            r##"
              def call(name:, trigger: "fallback")
                "#{name}-#{trigger}"
              end
            "##,
            "public.trigger_default",
            NativeCallContext::new(
                ruby_args(runtime, &[("name", "Ada")]),
                ruby_argv(runtime, &["Ada"]),
            ),
        )?;
        let trigger_result = runtime.run_native_cached(
            54.into(),
            r##"
              def call(trigger:, new:, old:)
                "#{trigger.name}-#{new["name"]}-#{old["name"]}"
              end
            "##,
            "public.trigger_explicit",
            NativeCallContext::with_trigger(
                runtime.ruby().hash_new(),
                ruby_argv(runtime, &["suffix"]),
                ruby_trigger_context(runtime),
            ),
        )?;

        ensure_eq(
            &ruby_string(non_trigger_result),
            &String::from("Ada-fallback"),
            "non-trigger keyword default should remain intact",
        )?;
        ensure_eq(
            &ruby_string(trigger_result),
            &String::from("people_update-Ada-Grace"),
            "trigger keywords should still dispatch when trigger context exists",
        )?;
        Ok(())
    }

    fn assert_setof_dispatch(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let returned_args = runtime.ruby().hash_new();
        returned_args
            .aset("limit", 3)
            .expect("setof args should accept integers");
        let returned_rows = runtime.run_native_setof_cached(
            50.into(),
            r#"
              def call(limit:)
                1.upto(limit).map { |value| "item-#{value}" }
              end
            "#,
            "public.returned_rows",
            NativeCallContext::new(returned_args, runtime.ruby().ary_from_iter([3])),
        )?;
        let yielded_args = runtime.ruby().hash_new();
        yielded_args
            .aset("limit", 2)
            .expect("yield args should accept integers");
        let yielded_rows = runtime.run_native_setof_cached(
            51.into(),
            r#"
              def call(limit:)
                1.upto(limit) { |value| yield "yield-#{value}" }
                nil
              end
            "#,
            "public.yielded_rows",
            NativeCallContext::new(yielded_args, runtime.ruby().ary_from_iter([2])),
        )?;

        let returned_rows = returned_rows.to_vec::<String>().map_err(|error| {
            assertion_error(format!("setof array should contain strings: {error}"))
        })?;
        let yielded_rows = yielded_rows.to_vec::<String>().map_err(|error| {
            assertion_error(format!("yielded rows should contain strings: {error}"))
        })?;

        ensure_eq(
            &returned_rows,
            &vec![
                String::from("item-1"),
                String::from("item-2"),
                String::from("item-3"),
            ],
            "returned setof rows",
        )?;
        ensure_eq(
            &yielded_rows,
            &vec![String::from("yield-1"), String::from("yield-2")],
            "yielded setof rows",
        )?;
        Ok(())
    }

    fn assert_clean_ruby_backtraces(runtime: &RubyRuntime<'_>) {
        let error = runtime
            .run_native_cached(
                52.into(),
                "module Formatting\n  def self.fail!\n    raise ArgumentError, \"boom\"\n  end\nend\n\ndef call\n  Formatting.fail!\nend",
                "postr://function/public.error_example#51",
                NativeCallContext::new(runtime.ruby().hash_new(), runtime.ruby().ary_new()),
            )
            .expect_err("runtime error should surface as RubyExecution");

        let PostrError::RubyExecution(message) = error else {
            panic!("expected RubyExecution error");
        };

        assert!(message.contains("ArgumentError: boom"));
        assert!(message.contains("postr://function/public.error_example#51:"));
        assert!(!message.contains("__postr_dispatch_call__"));
        assert!(!message.contains("__postr_cached_dispatch__"));
        assert!(!message.contains("PostrRuntime.run_cached"));
        assert!(!message.contains("eval:"));
    }

    fn assert_missing_call_rejected(runtime: &RubyRuntime<'_>) {
        let missing_call_error = runtime
            .validate_native_callable("name.upcase", "public.missing_call")
            .expect_err("native ruby functions should require def call(...)");

        assert!(
            missing_call_error
                .to_string()
                .contains("LANGUAGE ruby expected `def call(...)` on the function body")
        );
    }

    fn assert_extended_scalar_helpers(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let pg_time = runtime.build_time("09:10:11.123456")?;
        let pg_timetz = runtime.build_time_with_timezone("09:10:11.123456-05:30")?;
        let interval = runtime.build_interval(14, 2, 3_450_000)?;
        let uuid = runtime.build_uuid("550e8400-e29b-41d4-a716-446655440000")?;
        let network = runtime.build_network("192.168.1.42/24", "inet")?;
        let range = runtime.build_range(
            runtime.ruby().into_value(1_i32),
            runtime.ruby().into_value(4_i32),
            true,
            false,
            false,
            "integer",
        )?;
        let enum_symbol = runtime.ruby().to_symbol("calm").as_value();

        ensure_eq(
            &pg_time
                .funcall::<_, _, String>("strftime", ("%H:%M:%S.%6N",))
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?,
            &String::from("09:10:11.123456"),
            "postgres time helper",
        )?;
        ensure_eq(
            &pg_timetz
                .funcall::<_, _, String>("strftime", ("%H:%M:%S.%6N %:z",))
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?,
            &String::from("09:10:11.123456 -05:30"),
            "postgres timetz helper",
        )?;
        ensure_eq(
            &ruby_string(interval),
            &String::from("P1Y2M2DT3.45S"),
            "postgres interval helper",
        )?;
        ensure_eq(
            &ruby_string(uuid),
            &String::from("550e8400-e29b-41d4-a716-446655440000"),
            "postgres uuid helper",
        )?;
        ensure_eq(
            &ruby_string(network),
            &String::from("192.168.1.42/24"),
            "postgres network helper",
        )?;
        ensure_eq(
            &ruby_string(range),
            &String::from("[1,4)"),
            "postgres range helper",
        )?;
        ensure_eq(
            &runtime.scalar_text(enum_symbol, "public.postr_mood")?,
            &Some(String::from("calm")),
            "enum symbol scalar text",
        )?;
        ensure_eq(
            &runtime.scalar_text(network, "inet")?,
            &Some(String::from("192.168.1.42/24")),
            "network scalar text",
        )?;
        ensure_eq(
            &runtime.scalar_text(range, "int4range")?,
            &Some(String::from("[1,4)")),
            "range scalar text",
        )?;

        Ok(())
    }

    fn assert_security_config_caching(runtime: &RubyRuntime<'_>) -> Result<(), PostrError> {
        let default_config = RubySecurityConfig {
            extra_load_paths: Vec::new(),
            allowed_requires: Vec::new(),
            gem_home: None,
            allowed_gems: Vec::new(),
        };

        runtime.apply_security_config(&default_config)?;
        runtime.apply_security_config(&default_config)?;
        ensure_eq(
            &RubyRuntime::security_config_application_count()?,
            &1,
            "identical security config should use the fast restore path",
        )?;

        let helper_dir = std::env::temp_dir()
            .canonicalize()
            .map_err(PostrError::from)?;
        let changed_config = RubySecurityConfig {
            extra_load_paths: vec![helper_dir.to_string_lossy().into_owned()],
            allowed_requires: vec![String::from("json")],
            gem_home: None,
            allowed_gems: Vec::new(),
        };
        runtime.apply_security_config(&changed_config)?;
        ensure_eq(
            &RubyRuntime::security_config_application_count()?,
            &2,
            "changed security config should trigger a full apply",
        )?;

        Ok(())
    }

    #[test]
    fn native_function_runtime_supports_cache_and_ruby_first_dispatch() {
        with_test_runtime(|runtime| {
            assert_cached_compilation(runtime)?;
            assert_structured_call_helpers(runtime)?;
            assert_nested_module_helpers(runtime)?;
            assert_mixed_dispatch(runtime)?;
            assert_trigger_dispatch(runtime)?;
            assert_trigger_keyword_defaults(runtime)?;
            assert_setof_dispatch(runtime)?;
            assert_clean_ruby_backtraces(runtime);
            assert_missing_call_rejected(runtime);
            assert_extended_scalar_helpers(runtime)?;
            assert_security_config_caching(runtime)?;
            Ok(())
        })
        .unwrap();
    }
}
